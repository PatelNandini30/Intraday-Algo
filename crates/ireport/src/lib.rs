//! `ireport` — Excel/ZIP output via `rust_xlsxwriter`, written to disk or a
//! buffer (constant memory; OOM-safety Layer 2).
//!
//! Reproduces the EOD workbook shape: a dynamic Trade Sheet (trade-level fields
//! on the first leg row) + a Summary sheet, with a distinctive themed layout —
//! title bands, styled headers, banded trade groups, and sign-coloured P&L.

use anyhow::Result;
use rust_xlsxwriter::{Color, Format, FormatAlign, FormatBorder, Workbook, Worksheet};

use iengine::analytics::TradeAnalytics;
use iengine::{Analysis, ExitReason, Overlay, TradeLegRow};

const TRADE_HEADERS: &[&str] = &[
    "Trade", "Leg", "Index", "Entry Date", "Entry Time", "Exit Date", "Exit Time", "Expiry",
    "Entry Spot", "Exit Spot", "Type", "Strike", "B/S", "Qty", "Entry Price", "Exit Price",
    "MAE %", "MFE %", "Net P&L", "% P&L", "CE P&L", "PE P&L", "Spot P&L", "Net MAE 1",
    "Net MAE 2", "Cumulative", "Peak", "DD", "% DD", "Lowest NAV", "Live DD %", "Exit Reason",
];

// ── Theme palette ───────────────────────────────────────────────────────────
const TITLE_BG: Color = Color::RGB(0x4F46E5); // indigo-600
const HEADER_BG: Color = Color::RGB(0x1E293B); // slate-800
const BAND_BG: Color = Color::RGB(0xEEF2FF); // indigo-50
const SECTION_BG: Color = Color::RGB(0xE0E7FF); // indigo-100
const POS: Color = Color::RGB(0x059669); // emerald-600
const NEG: Color = Color::RGB(0xDC2626); // red-600
const GROUP_BORDER: Color = Color::RGB(0x818CF8); // indigo-400
const GRID: Color = Color::RGB(0xE2E8F0); // slate-200
const MUTED: Color = Color::RGB(0x64748B); // slate-500

fn hhmm(min: u16) -> String {
    format!("{:02}:{:02}", min / 60, min % 60)
}

fn reason_str(r: ExitReason) -> &'static str {
    match r {
        ExitReason::Time => "TIME",
        ExitReason::StopLoss => "SL",
        ExitReason::Target => "TARGET",
        ExitReason::TrailingStop => "TRAIL SL",
        ExitReason::OverallSl => "OVERALL SL",
        ExitReason::OverallTarget => "OVERALL TGT",
        ExitReason::SpotAdjust => "SPOT ADJ",
        ExitReason::CompleteStopLoss => "COMPLETE SL",
        ExitReason::CompleteTarget => "COMPLETE TGT",
        ExitReason::FilterEnd => "FILTER END",
        ExitReason::Rollover => "ROLLOVER",
    }
}

/// Gap (days) above which a new patch starts in the patch-wise sheet.
const PATCH_GAP_DAYS: i64 = 7;

// ── Format builders ─────────────────────────────────────────────────────────
fn f_title() -> Format {
    Format::new()
        .set_bold()
        .set_font_size(15)
        .set_font_color(Color::White)
        .set_background_color(TITLE_BG)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
}

fn f_subtitle() -> Format {
    Format::new()
        .set_font_size(10)
        .set_font_color(Color::RGB(0xC7D2FE))
        .set_background_color(TITLE_BG)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
}

fn f_header() -> Format {
    Format::new()
        .set_bold()
        .set_font_size(9)
        .set_font_color(Color::White)
        .set_background_color(HEADER_BG)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(HEADER_BG)
        .set_text_wrap()
}

/// Body cell. `band` shades alternate trade groups; `top` draws the group
/// separator; `color` overrides font colour (sign colouring); `num` is the
/// number format string (empty = plain text).
fn f_cell(band: bool, top: bool, color: Option<Color>, num: &str, align: FormatAlign) -> Format {
    let mut f = Format::new()
        .set_font_size(10)
        .set_align(align)
        .set_align(FormatAlign::VerticalCenter)
        .set_border_bottom(FormatBorder::Thin)
        .set_border_color(GRID);
    if band {
        f = f.set_background_color(BAND_BG);
    }
    if top {
        f = f.set_border_top(FormatBorder::Medium).set_border_top_color(GROUP_BORDER);
    }
    if let Some(c) = color {
        f = f.set_font_color(c);
    }
    if !num.is_empty() {
        f = f.set_num_format(num);
    }
    f
}

fn sign_color(v: f64) -> Color {
    if v >= 0.0 {
        POS
    } else {
        NEG
    }
}

/// Build the workbook in memory and return the .xlsx bytes.
pub fn workbook_bytes(symbol: &str, rows: &[TradeLegRow], analysis: &Analysis) -> Result<Vec<u8>> {
    let mut wb = Workbook::new();
    write_summary_sheet(&mut wb, symbol, analysis)?;
    write_trade_sheet(&mut wb, symbol, rows, analysis)?;
    write_patch_sheet(&mut wb, analysis)?;
    Ok(wb.save_to_buffer()?)
}

/// Build the workbook in memory including a Combined (Midcap overlay) sheet.
pub fn workbook_bytes_overlay(
    symbol: &str,
    rows: &[TradeLegRow],
    analysis: &Analysis,
    overlay: &Overlay,
) -> Result<Vec<u8>> {
    let mut wb = Workbook::new();
    write_summary_sheet(&mut wb, symbol, analysis)?;
    write_trade_sheet(&mut wb, symbol, rows, analysis)?;
    write_patch_sheet(&mut wb, analysis)?;
    write_combined_sheet(&mut wb, overlay)?;
    Ok(wb.save_to_buffer()?)
}

/// Write the workbook directly to a path (streamed by the library).
pub fn write_workbook(
    path: &std::path::Path,
    symbol: &str,
    rows: &[TradeLegRow],
    analysis: &Analysis,
) -> Result<()> {
    let mut wb = Workbook::new();
    write_summary_sheet(&mut wb, symbol, analysis)?;
    write_trade_sheet(&mut wb, symbol, rows, analysis)?;
    write_patch_sheet(&mut wb, analysis)?;
    wb.save(path)?;
    Ok(())
}

/// Write the workbook including a Combined (Midcap overlay) sheet.
pub fn write_workbook_overlay(
    path: &std::path::Path,
    symbol: &str,
    rows: &[TradeLegRow],
    analysis: &Analysis,
    overlay: &Overlay,
) -> Result<()> {
    let mut wb = Workbook::new();
    write_summary_sheet(&mut wb, symbol, analysis)?;
    write_trade_sheet(&mut wb, symbol, rows, analysis)?;
    write_patch_sheet(&mut wb, analysis)?;
    write_combined_sheet(&mut wb, overlay)?;
    wb.save(path)?;
    Ok(())
}

/// Sticky title + subtitle band across `ncols`, returns the next free row.
fn write_title(ws: &mut Worksheet, ncols: u16, title: &str, subtitle: &str) -> Result<u32> {
    ws.set_row_height(0, 30)?;
    ws.set_row_height(1, 16)?;
    ws.merge_range(0, 0, 0, ncols - 1, title, &f_title())?;
    ws.merge_range(1, 0, 1, ncols - 1, subtitle, &f_subtitle())?;
    Ok(3) // leave row 2 blank
}

fn write_trade_sheet(
    wb: &mut Workbook,
    symbol: &str,
    rows: &[TradeLegRow],
    analysis: &Analysis,
) -> Result<()> {
    let ws = wb.add_worksheet();
    ws.set_name("Trade Sheet")?;
    let ncols = TRADE_HEADERS.len() as u16;

    let s = &analysis.summary;
    let hdr_row = write_title(
        ws,
        ncols,
        &format!("{symbol}  ·  Trade Sheet"),
        &format!(
            "{} trades   |   Net P&L  {:.2}%  ({:.2} pts)   |   Win {:.1}%   |   Max DD {:.2}%",
            s.num_trades, s.total_pnl_pct, s.total_pnl, s.win_pct, s.max_dd_pct
        ),
    )?;

    // Header row.
    let hf = f_header();
    for (c, h) in TRADE_HEADERS.iter().enumerate() {
        ws.write_string_with_format(hdr_row, c as u16, *h, &hf)?;
    }
    ws.set_row_height(hdr_row, 26)?;

    // Column widths.
    let widths: &[(u16, f64)] = &[
        (0, 6.0), (1, 5.0), (2, 9.0), (3, 11.0), (4, 8.0), (5, 11.0), (6, 8.0), (7, 11.0),
        (8, 10.0), (9, 10.0), (10, 6.0), (11, 9.0), (12, 5.0), (13, 6.0), (14, 10.0), (15, 10.0),
        (16, 8.0), (17, 8.0), (18, 10.0), (19, 8.0), (20, 11.0), (21, 10.0), (22, 8.0), (23, 7.0),
        (24, 10.0), (25, 9.0), (26, 11.0),
    ];
    for &(c, w) in widths {
        ws.set_column_width(c, w)?;
    }

    use std::collections::HashMap;
    let agg: HashMap<u32, &TradeAnalytics> =
        analysis.trades.iter().map(|t| (t.trade_id, t)).collect();

    let mut order: Vec<&TradeLegRow> = rows.iter().collect();
    order.sort_by(|a, b| {
        a.entry_date
            .cmp(&b.entry_date)
            .then(a.trade_id.cmp(&b.trade_id))
            .then(a.leg_id.cmp(&b.leg_id))
    });

    const MONEY: &str = "#,##0.00";
    const PCT: &str = "0.00";

    let mut last_trade: Option<u32> = None;
    let mut band = false;
    let mut r: u32 = hdr_row + 1;
    for row in order {
        let first_leg = last_trade != Some(row.trade_id);
        if first_leg {
            band = !band; // flip band on each new trade group
        }
        last_trade = Some(row.trade_id);
        let top = first_leg;

        let txt = |a: FormatAlign| f_cell(band, top, None, "", a);
        let money = || f_cell(band, top, None, MONEY, FormatAlign::Right);
        let int = || f_cell(band, top, None, "0", FormatAlign::Center);

        let mut c = 0u16;
        ws.write_number_with_format(r, c, row.trade_id as f64, &int())?; c += 1;
        ws.write_number_with_format(r, c, row.leg_id as f64, &int())?; c += 1;
        let index_label = match row.roll_count {
            0 => symbol.to_string(),
            1 => format!("{symbol}R"),
            n => format!("{symbol}R{n}"),
        };
        ws.write_string_with_format(r, c, &index_label, &txt(FormatAlign::Center))?; c += 1;
        ws.write_string_with_format(r, c, &row.entry_date.to_string(), &txt(FormatAlign::Left))?; c += 1;
        ws.write_string_with_format(r, c, &hhmm(row.entry_minute), &txt(FormatAlign::Center))?; c += 1;
        ws.write_string_with_format(r, c, &row.exit_date.to_string(), &txt(FormatAlign::Left))?; c += 1;
        ws.write_string_with_format(r, c, &hhmm(row.exit_minute), &txt(FormatAlign::Center))?; c += 1;
        ws.write_string_with_format(r, c, &row.expiry.to_string(), &txt(FormatAlign::Left))?; c += 1;
        ws.write_number_with_format(r, c, row.entry_spot_x100 as f64 / 100.0, &money())?; c += 1;
        ws.write_number_with_format(r, c, row.exit_spot_x100 as f64 / 100.0, &money())?; c += 1;
        ws.write_string_with_format(r, c, match row.opt { idata::OptType::Ce => "CE", idata::OptType::Pe => "PE" }, &txt(FormatAlign::Center))?; c += 1;
        ws.write_number_with_format(r, c, row.strike_x100 as f64 / 100.0, &money())?; c += 1;
        ws.write_string_with_format(r, c, match row.side { idata::PosSide::Buy => "B", idata::PosSide::Sell => "S" }, &txt(FormatAlign::Center))?; c += 1;
        ws.write_number_with_format(r, c, row.qty as f64, &int())?; c += 1;
        ws.write_number_with_format(r, c, row.entry_x100 as f64 / 100.0, &money())?; c += 1;
        ws.write_number_with_format(r, c, row.exit_x100 as f64 / 100.0, &money())?; c += 1;
        ws.write_number_with_format(r, c, row.mae_pct, &f_cell(band, top, Some(NEG), PCT, FormatAlign::Right))?; c += 1;
        ws.write_number_with_format(r, c, row.mfe_pct, &f_cell(band, top, Some(POS), PCT, FormatAlign::Right))?; c += 1;

        // Trade-level fields on the first leg only; blanks (styled) elsewhere.
        if first_leg {
            if let Some(t) = agg.get(&row.trade_id) {
                ws.write_number_with_format(r, c, t.net_pnl, &f_cell(band, top, Some(sign_color(t.net_pnl)), PCT, FormatAlign::Right))?; c += 1;
                ws.write_number_with_format(r, c, t.pnl_pct, &f_cell(band, top, Some(sign_color(t.pnl_pct)), PCT, FormatAlign::Right))?; c += 1;
                ws.write_number_with_format(r, c, t.ce_pnl, &f_cell(band, top, Some(sign_color(t.ce_pnl)), PCT, FormatAlign::Right))?; c += 1;
                ws.write_number_with_format(r, c, t.pe_pnl, &f_cell(band, top, Some(sign_color(t.pe_pnl)), PCT, FormatAlign::Right))?; c += 1;
                ws.write_number_with_format(r, c, t.spot_pnl, &money())?; c += 1;
                ws.write_number_with_format(r, c, t.net_mae1, &f_cell(band, top, Some(NEG), PCT, FormatAlign::Right))?; c += 1;
                ws.write_number_with_format(r, c, t.net_mae2, &f_cell(band, top, Some(NEG), PCT, FormatAlign::Right))?; c += 1;
                ws.write_number_with_format(r, c, t.cumulative, &money())?; c += 1;
                ws.write_number_with_format(r, c, t.peak, &money())?; c += 1;
                ws.write_number_with_format(r, c, t.dd, &money())?; c += 1;
                ws.write_number_with_format(r, c, t.dd_pct, &f_cell(band, top, Some(NEG), PCT, FormatAlign::Right))?; c += 1;
                ws.write_number_with_format(r, c, t.lowest_nav, &money())?; c += 1;
                ws.write_number_with_format(r, c, t.live_dd, &f_cell(band, top, Some(NEG), PCT, FormatAlign::Right))?; c += 1;
            } else {
                for _ in 0..13 { ws.write_string_with_format(r, c, "", &money())?; c += 1; }
            }
        } else {
            for _ in 0..13 { ws.write_string_with_format(r, c, "", &txt(FormatAlign::Right))?; c += 1; }
        }
        ws.write_string_with_format(r, c, reason_str(row.exit_reason), &f_cell(band, top, Some(MUTED), "", FormatAlign::Center))?;
        r += 1;
    }

    ws.autofilter(hdr_row, 0, r.saturating_sub(1), ncols - 1)?;
    ws.set_freeze_panes(hdr_row + 1, 0)?;
    Ok(())
}

fn write_summary_sheet(wb: &mut Workbook, symbol: &str, analysis: &Analysis) -> Result<()> {
    let ws = wb.add_worksheet();
    ws.set_name("Summary")?;
    let s = &analysis.summary;

    ws.set_column_width(0, 26.0)?;
    ws.set_column_width(1, 16.0)?;
    ws.set_column_width(2, 4.0)?;
    ws.set_column_width(3, 26.0)?;
    ws.set_column_width(4, 16.0)?;

    let r0 = write_title(ws, 5, &format!("{symbol}  ·  Backtest Summary"), "Performance & risk overview")?;

    let label = || {
        Format::new()
            .set_font_size(10)
            .set_font_color(MUTED)
            .set_align(FormatAlign::Left)
            .set_border_bottom(FormatBorder::Thin)
            .set_border_color(GRID)
    };
    let val = |color: Option<Color>| {
        let mut f = Format::new()
            .set_bold()
            .set_font_size(11)
            .set_align(FormatAlign::Right)
            .set_border_bottom(FormatBorder::Thin)
            .set_border_color(GRID);
        if let Some(c) = color {
            f = f.set_font_color(c);
        }
        f
    };
    let section = |t: &str| -> (String, Format) {
        (
            t.to_string(),
            Format::new()
                .set_bold()
                .set_font_size(10)
                .set_font_color(Color::RGB(0x3730A3))
                .set_background_color(SECTION_BG)
                .set_align(FormatAlign::Left),
        )
    };

    // Two columns of KPI cards.
    // Left column: returns. Right column: risk + trade stats.
    let pf = if s.profit_factor.is_finite() { s.profit_factor } else { 0.0 };
    let rr = if s.reward_to_risk.is_finite() { s.reward_to_risk } else { 0.0 };
    let cm = if s.car_mdd.is_finite() { s.car_mdd } else { 0.0 };

    type Row = (&'static str, f64, Option<Color>, &'static str);
    let left: &[Row] = &[
        ("Total P&L (pts)", s.total_pnl, Some(sign_color(s.total_pnl)), "0.00"),
        ("Total P&L (% NAV)", s.total_pnl_pct, Some(sign_color(s.total_pnl_pct)), "0.00"),
        ("CAGR (%)", s.cagr, Some(sign_color(s.cagr)), "0.00"),
        ("Expectancy (%)", s.expectancy, Some(sign_color(s.expectancy)), "0.00"),
        ("Avg Win (%)", s.avg_win_pct, Some(POS), "0.00"),
        ("Avg Loss (%)", s.avg_loss_pct, Some(NEG), "0.00"),
        ("Max Win (%)", s.max_win_pct, Some(POS), "0.00"),
        ("Max Loss (%)", s.max_loss_pct, Some(NEG), "0.00"),
    ];
    let right: &[Row] = &[
        ("Max Drawdown (%)", s.max_dd_pct, Some(NEG), "0.00"),
        ("Live DD Max (%)", s.live_dd_max, Some(NEG), "0.00"),
        ("Live DD Avg (%)", s.live_dd_avg, Some(NEG), "0.00"),
        ("CAR / MDD", cm, None, "0.000"),
        ("Profit Factor", pf, None, "0.000"),
        ("Reward : Risk", rr, None, "0.000"),
        ("Max Win Streak", s.max_win_streak as f64, Some(POS), "0"),
        ("Max Loss Streak", s.max_loss_streak as f64, Some(NEG), "0"),
    ];

    let (lt, sf) = section("RETURNS");
    ws.write_string_with_format(r0, 0, &lt, &sf)?;
    ws.write_string_with_format(r0, 1, "", &sf)?;
    let (rt, sf2) = section("RISK & STATS");
    ws.write_string_with_format(r0, 3, &rt, &sf2)?;
    ws.write_string_with_format(r0, 4, "", &sf2)?;

    // Headline counters just under sections.
    let mut rr_ = r0 + 1;
    ws.write_string_with_format(rr_, 0, "Trades", &label())?;
    ws.write_number_with_format(rr_, 1, s.num_trades as f64, &val(None))?;
    ws.write_string_with_format(rr_, 3, "Win %", &label())?;
    ws.write_number_with_format(rr_, 4, s.win_pct, &val(if s.win_pct >= 50.0 { Some(POS) } else { Some(NEG) }))?;
    rr_ += 1;

    let n = left.len().max(right.len());
    for i in 0..n {
        if let Some((lbl, v, col, nf)) = left.get(i) {
            ws.write_string_with_format(rr_, 0, *lbl, &label())?;
            ws.write_number_with_format(rr_, 1, *v, &val(*col).set_num_format(*nf))?;
        }
        if let Some((lbl, v, col, nf)) = right.get(i) {
            ws.write_string_with_format(rr_, 3, *lbl, &label())?;
            ws.write_number_with_format(rr_, 4, *v, &val(*col).set_num_format(*nf))?;
        }
        rr_ += 1;
    }

    ws.set_freeze_panes(r0, 0)?;
    Ok(())
}

/// Patch-wise sheet: gap-split patches, each NAV re-based to 100.
fn write_patch_sheet(wb: &mut Workbook, analysis: &Analysis) -> Result<()> {
    let ws = wb.add_worksheet();
    ws.set_name("Patch-wise")?;
    let ncols: u16 = 8;
    let r0 = write_title(ws, ncols, "Patch-wise Analysis", "NAV re-based to 100 per continuous patch")?;

    for (c, w) in [(0, 7.0), (1, 12.0), (2, 12.0), (3, 9.0), (4, 12.0), (5, 11.0), (6, 8.0), (7, 10.0)] {
        ws.set_column_width(c, w)?;
    }

    let patch_hdr = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_font_color(Color::White)
        .set_background_color(TITLE_BG)
        .set_align(FormatAlign::Left);
    let col_hdr = f_header();
    const MONEY: &str = "#,##0.00";
    const PCT: &str = "0.00";

    let patches = iengine::patches(&analysis.trades, PATCH_GAP_DAYS);
    let mut r = r0;
    for p in &patches {
        ws.merge_range(
            r, 0, r, ncols - 1,
            &format!(
                "Patch {}   ·   {} → {}   ·   return {:.2}%   ·   maxDD {:.2}%",
                p.index, p.start, p.end, p.ret_pct, p.max_dd_pct
            ),
            &patch_hdr,
        )?;
        r += 1;
        for (c, h) in ["Trade", "Entry", "Exit", "P&L %", "Cumulative", "Peak", "% DD", "Live DD %"].iter().enumerate() {
            ws.write_string_with_format(r, c as u16, *h, &col_hdr)?;
        }
        r += 1;
        let mut band = false;
        for t in &p.trades {
            band = !band;
            ws.write_number_with_format(r, 0, t.trade_id as f64, &f_cell(band, false, None, "0", FormatAlign::Center))?;
            ws.write_string_with_format(r, 1, &t.entry_date.to_string(), &f_cell(band, false, None, "", FormatAlign::Left))?;
            ws.write_string_with_format(r, 2, &t.exit_date.to_string(), &f_cell(band, false, None, "", FormatAlign::Left))?;
            ws.write_number_with_format(r, 3, t.pnl_pct, &f_cell(band, false, Some(sign_color(t.pnl_pct)), PCT, FormatAlign::Right))?;
            ws.write_number_with_format(r, 4, t.cumulative, &f_cell(band, false, None, MONEY, FormatAlign::Right))?;
            ws.write_number_with_format(r, 5, t.peak, &f_cell(band, false, None, MONEY, FormatAlign::Right))?;
            ws.write_number_with_format(r, 6, t.dd_pct, &f_cell(band, false, Some(NEG), PCT, FormatAlign::Right))?;
            ws.write_number_with_format(r, 7, t.live_dd, &f_cell(band, false, Some(NEG), PCT, FormatAlign::Right))?;
            r += 1;
        }
        r += 1; // blank row between patches
    }
    Ok(())
}

/// Combined (Midcap overlay) sheet — Midcap + Combined columns per trade.
fn write_combined_sheet(wb: &mut Workbook, overlay: &Overlay) -> Result<()> {
    let ws = wb.add_worksheet();
    ws.set_name("Combined (Midcap)")?;
    let cols = [
        "Trade", "Entry", "Exit", "NIFTY % P&L", "Midcap Entry Spot", "Midcap Exit Spot",
        "Midcap No Of Days", "Midcap Rollover %", "Midcap Leg P&L %", "Midcap MAE", "Midcap MFE",
        "Combined Net P&L %", "Combined Final MAE", "Combined Cumulative", "Combined Peak",
        "Combined % DD", "Combined Lowest NAV", "Combined Live DD %",
    ];
    let ncols = cols.len() as u16;
    let r0 = write_title(ws, ncols, "Combined · NIFTY + Midcap Overlay", "Per-trade NIFTY leg + Midcap overlay, combined NAV")?;

    let hf = f_header();
    for (c, h) in cols.iter().enumerate() {
        ws.write_string_with_format(r0, c as u16, *h, &hf)?;
    }
    ws.set_row_height(r0, 26)?;
    ws.set_freeze_panes(r0 + 1, 0)?;

    const MONEY: &str = "#,##0.00";
    const PCT: &str = "0.00";
    let mut r = r0 + 1;
    let mut band = false;
    for t in &overlay.trades {
        band = !band;
        let m = |nf: &str, col: Option<Color>, a: FormatAlign| f_cell(band, false, col, nf, a);
        ws.write_number_with_format(r, 0, t.trade_id as f64, &m("0", None, FormatAlign::Center))?;
        ws.write_string_with_format(r, 1, &t.entry_date.to_string(), &m("", None, FormatAlign::Left))?;
        ws.write_string_with_format(r, 2, &t.exit_date.to_string(), &m("", None, FormatAlign::Left))?;
        ws.write_number_with_format(r, 3, t.nifty_pnl_pct, &m(PCT, Some(sign_color(t.nifty_pnl_pct)), FormatAlign::Right))?;
        ws.write_number_with_format(r, 4, t.midcap_entry_spot, &m(MONEY, None, FormatAlign::Right))?;
        ws.write_number_with_format(r, 5, t.midcap_exit_spot, &m(MONEY, None, FormatAlign::Right))?;
        ws.write_number_with_format(r, 6, t.midcap_no_of_days as f64, &m("0", None, FormatAlign::Center))?;
        ws.write_number_with_format(r, 7, t.midcap_rollover_pct, &m(PCT, None, FormatAlign::Right))?;
        ws.write_number_with_format(r, 8, t.midcap_leg_pnl_pct, &m(PCT, Some(sign_color(t.midcap_leg_pnl_pct)), FormatAlign::Right))?;
        ws.write_number_with_format(r, 9, t.midcap_mae, &m(PCT, Some(NEG), FormatAlign::Right))?;
        ws.write_number_with_format(r, 10, t.midcap_mfe, &m(PCT, Some(POS), FormatAlign::Right))?;
        ws.write_number_with_format(r, 11, t.combined_net_pct, &m(PCT, Some(sign_color(t.combined_net_pct)), FormatAlign::Right))?;
        ws.write_number_with_format(r, 12, t.combined_final_mae, &m(PCT, Some(NEG), FormatAlign::Right))?;
        ws.write_number_with_format(r, 13, t.combined_cumulative, &m(MONEY, None, FormatAlign::Right))?;
        ws.write_number_with_format(r, 14, t.combined_peak, &m(MONEY, None, FormatAlign::Right))?;
        ws.write_number_with_format(r, 15, t.combined_dd_pct, &m(PCT, Some(NEG), FormatAlign::Right))?;
        ws.write_number_with_format(r, 16, t.combined_lowest_nav, &m(MONEY, None, FormatAlign::Right))?;
        ws.write_number_with_format(r, 17, t.combined_live_dd, &m(PCT, Some(NEG), FormatAlign::Right))?;
        r += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_nonempty_workbook() {
        // Empty analysis still produces a valid workbook.
        let a = Analysis::default();
        let bytes = workbook_bytes("NIFTY", &[], &a).unwrap();
        // xlsx is a zip → starts with "PK".
        assert!(bytes.len() > 100);
        assert_eq!(&bytes[0..2], b"PK");
    }
}
