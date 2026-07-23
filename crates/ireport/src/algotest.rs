//! AlgoTest-parity workbook for the NIFTY + Midcap overlay.
//!
//! Reproduces the look of `Algo_Test_Software`'s 3-sheet combo export
//! (`excel_builder.py`): a **Trade Sheet** with Midcap + Combined columns
//! merged inline, a **Summary** sheet, and a **Patch wise** phase-distribution
//! sheet — same navy palette, Calibri font, green/red P&L colouring, column
//! sets and number formats. Values stay in this engine's POINTS convention
//! (never rupees), so the ₹ symbol is dropped but every layout detail matches.

use anyhow::Result;
use chrono::NaiveDate;
use rust_xlsxwriter::{Color, Format, FormatAlign, FormatBorder, Workbook, Worksheet};

use iengine::{Analysis, Overlay, SkipInfo, TradeLegRow};

// ── Palette (matches excel_builder.py C object) ──────────────────────────────
const NAVY: Color = Color::RGB(0x1F3864);
const SECTION: Color = Color::RGB(0x2C5F8A);
const HEADER: Color = Color::RGB(0x34495E);
const SUBHDR_BG: Color = Color::RGB(0xD6E4F7);
const SUBHDR_TX: Color = Color::RGB(0x1F3864);
const GREEN_BG: Color = Color::RGB(0xD4EFDF);
const GREEN_TX: Color = Color::RGB(0x1E7E34);
const RED_BG: Color = Color::RGB(0xFDE8E8);
const RED_TX: Color = Color::RGB(0xC0392B);
const LABEL_BG: Color = Color::RGB(0xF2F6FA);
const ALT_ROW: Color = Color::RGB(0xF9FBFD);
const BORDER: Color = Color::RGB(0xB0C4D8);
const WHITE: Color = Color::White;
const DARK: Color = Color::RGB(0x1A1A2E);
const DARK2: Color = Color::RGB(0x2C3E50);
const SUB_GREY: Color = Color::RGB(0x555555);

const FONT: &str = "Calibri";

fn bordered() -> Format {
    Format::new().set_border(FormatBorder::Thin).set_border_color(BORDER)
}

fn gv(v: f64) -> Color {
    if v >= 0.0 {
        GREEN_TX
    } else {
        RED_TX
    }
}

fn fmt_pct(v: f64) -> String {
    format!("{}{:.2}%", if v >= 0.0 { "+" } else { "" }, v)
}

/// Thousands-separated fixed-point, mirroring Python's `{:,.Nf}`.
fn thousands(v: f64, dp: usize) -> String {
    let neg = v < 0.0;
    let s = format!("{:.*}", dp, v.abs());
    let (int_part, frac) = match s.split_once('.') {
        Some((i, f)) => (i.to_string(), Some(f.to_string())),
        None => (s, None),
    };
    let bytes = int_part.as_bytes();
    let mut grouped = String::new();
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(*b as char);
    }
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    out.push_str(&grouped);
    if let Some(f) = frac {
        out.push('.');
        out.push_str(&f);
    }
    out
}

// ── Per-trade joined aggregate (NIFTY analytics ⋈ Midcap/Combined overlay) ────
struct Agg {
    seq: usize,
    trade_id: u32,
    /// Spot-adjustment segment within the trade (0 = original entry). Each
    /// (trade_id, segment) is its own NAV node = one displayed trade.
    segment: u32,
    entry_date: NaiveDate,
    exit_date: NaiveDate,
    // NIFTY
    nifty_entry_spot: f64,
    nifty_exit_spot: f64,
    ce_pnl: f64,
    pe_pnl: f64,
    ce_pct_frac: f64,
    pe_pct_frac: f64,
    spot_pnl: f64,
    spot_pct_frac: f64,
    ce_leg_mae: f64,
    // NIFTY trade-level (used by the non-overlay Trade Sheet / Summary).
    nifty_net: f64,
    nifty_pct: f64,
    nifty_cum: f64,
    nifty_peak: f64,
    nifty_dd: f64,
    nifty_pct_dd_frac: f64,
    nifty_lowest_nav: f64,
    nifty_live_dd: f64,
    nifty_nm1: f64,
    nifty_nm2: f64,
    nifty_final_mae: f64,
    // Midcap
    mid_entry_spot: f64,
    mid_exit_spot: f64,
    mid_spot_pnl: f64,
    /// Midcap Spot P&L as a PERCENT number (e.g. -0.1656 = -0.1656%), matching the
    /// EOD reference (`spot_pnl/entry*100`) and the sibling Midcap Hypo P&L %
    /// column. (Was stored as a raw fraction, which displayed as tiny "0.00xx".)
    mid_spot_pct: f64,
    mid_days: i64,
    mid_rollover_pct: f64,
    mid_hypo_pnl: f64,
    mid_hypo_pnl_pct: f64,
    mid_mae: f64,
    mid_mfe: f64,
    // Combined
    comb_net: f64,
    comb_net_pct: f64,
    comb_cum: f64,
    comb_peak: f64,
    comb_dd: f64,
    comb_pct_dd: f64,
    comb_nm1: f64,
    comb_nm2: f64,
    comb_final_mae: f64,
    comb_lowest_nav: f64,
    comb_live_dd: f64,
}

/// Build the chronological per-trade aggregates joining NIFTY analytics with the
/// Midcap/Combined overlay. `overlay.trades[i]` ⋈ `analysis.trades[i]` (built in
/// the same order by `compute_overlay`).
fn build_aggs(rows: &[TradeLegRow], analysis: &Analysis, overlay: &Overlay) -> Vec<Agg> {
    use std::collections::HashMap;
    // Per-NODE (trade_id, segment) NIFTY leg sums (matching compute_overlay's
    // by-node maps for the Combined MAE pairing) and spot lookups. Keying by
    // node is required so a spot-adjust re-entry segment uses its own NIFTY
    // MAE/MFE, not the whole trade's sum.
    let mut nmae: HashMap<(u32, u32), f64> = HashMap::new();
    let mut nmfe: HashMap<(u32, u32), f64> = HashMap::new();
    let mut entry_spot: HashMap<(u32, u32), f64> = HashMap::new();
    let mut exit_spot: HashMap<(u32, u32), f64> = HashMap::new();
    let mut ce_leg_mae: HashMap<(u32, u32), f64> = HashMap::new();
    let mut first_min: HashMap<(u32, u32), u16> = HashMap::new();
    for r in rows {
        let node = (r.trade_id, r.segment);
        *nmae.entry(node).or_default() += r.mae_pct;
        *nmfe.entry(node).or_default() += r.mfe_pct;
        let take = first_min.get(&node).map(|&m| r.entry_minute < m).unwrap_or(true);
        if take {
            first_min.insert(node, r.entry_minute);
            entry_spot.insert(node, r.entry_spot_x100 as f64 / 100.0);
            exit_spot.insert(node, r.exit_spot_x100 as f64 / 100.0);
        }
        if matches!(r.opt, idata::OptType::Ce) {
            ce_leg_mae.entry(node).or_insert(r.mae_pct);
        }
    }

    let mut aggs: Vec<Agg> = Vec::with_capacity(overlay.trades.len());
    for (ct, ta) in overlay.trades.iter().zip(analysis.trades.iter()) {
        let node = (ta.trade_id, ta.segment);
        let es = *entry_spot.get(&node).unwrap_or(&0.0);
        let xs = *exit_spot.get(&node).unwrap_or(&0.0);
        let n_mae = *nmae.get(&node).unwrap_or(&0.0);
        let n_mfe = *nmfe.get(&node).unwrap_or(&0.0);
        // Midcap spot-only (strip the rollover carry) and hypothetical leg points.
        let mid_spot_pct = ct.midcap_leg_pnl_pct - ct.midcap_rollover_pct; // percent
        let mid_hypo_pnl = ct.midcap_leg_pnl_pct / 100.0 * ct.midcap_entry_spot;
        let mid_spot_pnl = mid_spot_pct / 100.0 * ct.midcap_entry_spot;
        let comb_net = ta.net_pnl + mid_hypo_pnl;
        aggs.push(Agg {
            seq: 0,
            trade_id: ct.trade_id,
            segment: ta.segment,
            entry_date: ct.entry_date,
            exit_date: ct.exit_date,
            nifty_entry_spot: es,
            nifty_exit_spot: xs,
            ce_pnl: ta.ce_pnl,
            pe_pnl: ta.pe_pnl,
            ce_pct_frac: if es != 0.0 { ta.ce_pnl / es } else { 0.0 },
            pe_pct_frac: if es != 0.0 { ta.pe_pnl / es } else { 0.0 },
            spot_pnl: ta.spot_pnl,
            spot_pct_frac: if es != 0.0 { ta.spot_pnl / es } else { 0.0 },
            ce_leg_mae: *ce_leg_mae.get(&node).unwrap_or(&0.0),
            nifty_net: ta.net_pnl,
            nifty_pct: ta.pnl_pct,
            nifty_cum: ta.cumulative,
            nifty_peak: ta.peak,
            nifty_dd: ta.dd,
            nifty_pct_dd_frac: if ta.peak != 0.0 { ta.dd / ta.peak } else { 0.0 },
            nifty_lowest_nav: ta.lowest_nav,
            nifty_live_dd: ta.live_dd,
            nifty_nm1: ta.net_mae1,
            nifty_nm2: ta.net_mae2,
            nifty_final_mae: ta.final_mae,
            mid_entry_spot: ct.midcap_entry_spot,
            mid_exit_spot: ct.midcap_exit_spot,
            mid_spot_pnl,
            mid_spot_pct,
            mid_days: ct.midcap_no_of_days,
            mid_rollover_pct: ct.midcap_rollover_pct,
            mid_hypo_pnl,
            mid_hypo_pnl_pct: ct.midcap_leg_pnl_pct,
            mid_mae: ct.midcap_mae,
            mid_mfe: ct.midcap_mfe,
            comb_net,
            comb_net_pct: ct.combined_net_pct,
            comb_cum: ct.combined_cumulative,
            comb_peak: ct.combined_peak,
            comb_dd: ct.combined_cumulative - ct.combined_peak,
            comb_pct_dd: ct.combined_dd_pct,
            comb_nm1: ct.midcap_mfe + n_mae,
            comb_nm2: ct.midcap_mae + n_mfe,
            comb_final_mae: ct.combined_final_mae,
            comb_lowest_nav: ct.combined_lowest_nav,
            comb_live_dd: ct.combined_live_dd,
        });
    }
    // Chronological order + sequential display number.
    aggs.sort_by(|a, b| a.entry_date.cmp(&b.entry_date).then(a.trade_id.cmp(&b.trade_id)).then(a.segment.cmp(&b.segment)));
    for (i, a) in aggs.iter_mut().enumerate() {
        a.seq = i + 1;
    }
    aggs
}

/// NIFTY-only per-trade aggregates (no Midcap overlay). Combined/Midcap fields
/// stay zeroed — the non-overlay Trade Sheet / Summary never read them.
fn build_aggs_nifty(rows: &[TradeLegRow], analysis: &Analysis) -> Vec<Agg> {
    use std::collections::HashMap;
    // Per-NODE (trade_id, segment) spot lookups — each spot-adjust segment is its
    // own NAV node = one displayed trade.
    let mut entry_spot: HashMap<(u32, u32), f64> = HashMap::new();
    let mut exit_spot: HashMap<(u32, u32), f64> = HashMap::new();
    let mut ce_leg_mae: HashMap<(u32, u32), f64> = HashMap::new();
    let mut first_min: HashMap<(u32, u32), u16> = HashMap::new();
    for r in rows {
        let node = (r.trade_id, r.segment);
        let take = first_min.get(&node).map(|&m| r.entry_minute < m).unwrap_or(true);
        if take {
            first_min.insert(node, r.entry_minute);
            entry_spot.insert(node, r.entry_spot_x100 as f64 / 100.0);
            exit_spot.insert(node, r.exit_spot_x100 as f64 / 100.0);
        }
        if matches!(r.opt, idata::OptType::Ce) {
            ce_leg_mae.entry(node).or_insert(r.mae_pct);
        }
    }
    let mut aggs: Vec<Agg> = Vec::with_capacity(analysis.trades.len());
    for ta in &analysis.trades {
        let node = (ta.trade_id, ta.segment);
        let es = *entry_spot.get(&node).unwrap_or(&0.0);
        let xs = *exit_spot.get(&node).unwrap_or(&0.0);
        aggs.push(Agg {
            seq: 0,
            trade_id: ta.trade_id,
            segment: ta.segment,
            entry_date: ta.entry_date,
            exit_date: ta.exit_date,
            nifty_entry_spot: es,
            nifty_exit_spot: xs,
            ce_pnl: ta.ce_pnl,
            pe_pnl: ta.pe_pnl,
            ce_pct_frac: if es != 0.0 { ta.ce_pnl / es } else { 0.0 },
            pe_pct_frac: if es != 0.0 { ta.pe_pnl / es } else { 0.0 },
            spot_pnl: ta.spot_pnl,
            spot_pct_frac: if es != 0.0 { ta.spot_pnl / es } else { 0.0 },
            ce_leg_mae: *ce_leg_mae.get(&node).unwrap_or(&0.0),
            nifty_net: ta.net_pnl,
            nifty_pct: ta.pnl_pct,
            nifty_cum: ta.cumulative,
            nifty_peak: ta.peak,
            nifty_dd: ta.dd,
            nifty_pct_dd_frac: if ta.peak != 0.0 { ta.dd / ta.peak } else { 0.0 },
            nifty_lowest_nav: ta.lowest_nav,
            nifty_live_dd: ta.live_dd,
            nifty_nm1: ta.net_mae1,
            nifty_nm2: ta.net_mae2,
            nifty_final_mae: ta.final_mae,
            mid_entry_spot: 0.0,
            mid_exit_spot: 0.0,
            mid_spot_pnl: 0.0,
            mid_spot_pct: 0.0,
            mid_days: 0,
            mid_rollover_pct: 0.0,
            mid_hypo_pnl: 0.0,
            mid_hypo_pnl_pct: 0.0,
            mid_mae: 0.0,
            mid_mfe: 0.0,
            comb_net: 0.0,
            comb_net_pct: 0.0,
            comb_cum: 0.0,
            comb_peak: 0.0,
            comb_dd: 0.0,
            comb_pct_dd: 0.0,
            comb_nm1: 0.0,
            comb_nm2: 0.0,
            comb_final_mae: 0.0,
            comb_lowest_nav: 0.0,
            comb_live_dd: 0.0,
        });
    }
    aggs.sort_by(|a, b| a.entry_date.cmp(&b.entry_date).then(a.trade_id.cmp(&b.trade_id)).then(a.segment.cmp(&b.segment)));
    for (i, a) in aggs.iter_mut().enumerate() {
        a.seq = i + 1;
    }
    aggs
}

/// Top-level: write the three AlgoTest-style sheets in tab order (Midcap on).
pub fn write_overlay_workbook(
    wb: &mut Workbook,
    symbol: &str,
    rows: &[TradeLegRow],
    analysis: &Analysis,
    overlay: &Overlay,
    segments: &[(NaiveDate, NaiveDate)],
    skips: &[SkipInfo],
) -> Result<()> {
    let aggs = build_aggs(rows, analysis, overlay);
    let has_ce = rows.iter().any(|r| matches!(r.opt, idata::OptType::Ce));
    let has_pe = rows.iter().any(|r| matches!(r.opt, idata::OptType::Pe));
    write_trade_sheet(wb, rows, &aggs, true, has_ce, has_pe)?;
    write_summary_sheet(wb, symbol, &aggs, Some(overlay), true, has_ce, has_pe)?;
    write_patch_wise_sheet(wb, &aggs, has_ce, has_pe, segments)?;
    write_skips_sheet(wb, skips)?;
    Ok(())
}

/// Top-level: NIFTY-only — Trade Sheet + Summary in the AlgoTest navy style
/// (no Patch-wise sheet, matching the reference software's non-midcap export).
pub fn write_nifty_workbook(
    wb: &mut Workbook,
    symbol: &str,
    rows: &[TradeLegRow],
    analysis: &Analysis,
    skips: &[SkipInfo],
) -> Result<()> {
    let aggs = build_aggs_nifty(rows, analysis);
    let has_ce = rows.iter().any(|r| matches!(r.opt, idata::OptType::Ce));
    let has_pe = rows.iter().any(|r| matches!(r.opt, idata::OptType::Pe));
    write_trade_sheet(wb, rows, &aggs, false, has_ce, has_pe)?;
    write_summary_sheet(wb, symbol, &aggs, None, false, has_ce, has_pe)?;
    write_skips_sheet(wb, skips)?;
    Ok(())
}

// ── Sheet: Skips ─────────────────────────────────────────────────────────────

/// A "Skips" sheet: one row per trade that was NOT taken, with the date it would
/// have entered and the reason a leg couldn't be priced (no minute liquidity, no
/// data, wait&trade unmet, …). Always written so a gap in the tradesheet is
/// explained rather than silent; shows an all-clear note when nothing skipped.
fn write_skips_sheet(wb: &mut Workbook, skips: &[SkipInfo]) -> Result<()> {
    let ws = wb.add_worksheet();
    ws.set_name("Skips")?;
    ws.set_column_width(0, 8.0)?;
    ws.set_column_width(1, 16.0)?;
    ws.set_column_width(2, 92.0)?;

    let title = Format::new()
        .set_bold()
        .set_font_color(WHITE)
        .set_background_color(NAVY)
        .set_font_name(FONT)
        .set_align(FormatAlign::VerticalCenter);
    ws.merge_range(0, 0, 0, 2, "Skipped Trades — entries that could not be taken", &title)?;
    ws.set_row_height(0, 22.0)?;

    let hdr = Format::new()
        .set_bold()
        .set_font_color(WHITE)
        .set_background_color(HEADER)
        .set_font_name(FONT)
        .set_border(FormatBorder::Thin)
        .set_border_color(BORDER)
        .set_align(FormatAlign::Center);
    for (c, name) in ["Trade #", "Entry Date", "Reason not taken"].iter().enumerate() {
        ws.write_string_with_format(1, c as u16, *name, &hdr)?;
    }

    if skips.is_empty() {
        let ok = Format::new()
            .set_font_color(GREEN_TX)
            .set_background_color(GREEN_BG)
            .set_font_name(FONT)
            .set_border(FormatBorder::Thin)
            .set_border_color(BORDER);
        ws.merge_range(
            2,
            0,
            2,
            2,
            "No trades were skipped — every scheduled entry filled from real minute data.",
            &ok,
        )?;
        return Ok(());
    }

    let num = bordered().set_font_name(FONT).set_align(FormatAlign::Center);
    let date_f = bordered()
        .set_font_name(FONT)
        .set_align(FormatAlign::Center)
        .set_num_format("dd/mm/yyyy");
    let reason_f = bordered().set_font_name(FONT).set_font_color(RED_TX);
    let mut r = 2u32;
    for s in skips {
        let bg = if r % 2 == 0 { WHITE } else { ALT_ROW };
        ws.write_number_with_format(r, 0, s.trade_id as f64, &num.clone().set_background_color(bg))?;
        ws.write_with_format(r, 1, &to_xdt(s.entry_date)?, &date_f.clone().set_background_color(bg))?;
        ws.write_string_with_format(r, 2, &s.reason, &reason_f.clone().set_background_color(bg))?;
        r += 1;
    }
    Ok(())
}

// ── Sheet 1: Trade Sheet ─────────────────────────────────────────────────────

const TRUE_PCT: &[&str] = &["Spot P&L %", "CE P&L %", "PE P&L %", "%DD"];
const MAE_SET: &[&str] = &[
    "MAE", "MFE", "Net MAE 1", "Net MAE 2", "Final MAE", "Midcap MAE", "Midcap MFE",
    "Combined Net MAE 1", "Combined Net MAE 2", "Combined Final MAE",
];

/// Columns written only on the first leg of a trade (trade-level / overlay).
fn is_trade_level(key: &str) -> bool {
    matches!(
        key,
        "Net MAE 1" | "Net MAE 2" | "Final MAE" | "Net P&L" | "% P&L" | "Cumulative" | "Peak"
            | "DD" | "%DD" | "Lowest NAV" | "Actual Live DD" | "Midcap Entry Spot"
            | "Midcap Exit Spot" | "Midcap Spot P&L" | "Midcap Spot P&L %" | "Midcap No Of Days"
            | "Midcap Rollover Cost %" | "Midcap Hypo P&L" | "Midcap Hypo P&L %" | "Midcap MAE"
            | "Midcap MFE" | "Combined Net P&L" | "Combined Net P&L %" | "Combined Cumulative"
            | "Combined Peak" | "Combined DD" | "Combined %DD" | "Combined Net MAE 1"
            | "Combined Net MAE 2" | "Combined Final MAE" | "Combined Lowest NAV"
            | "Combined Actual Live DD"
    )
}
#[derive(Clone)]
enum Cell {
    N(f64),
    T(String),
    Date(NaiveDate),
    Blank,
}

fn hhmm(min: u16) -> String {
    format!("{:02}:{:02}", min / 60, min % 60)
}

fn col_width(key: &str) -> f64 {
    match key {
        "Leg" => 12.0,
        "Entry Time" | "Exit Time" => 8.0,
        "Entry Date" | "Exit Date" => 13.0,
        "Entry Spot" | "Exit Spot" => 12.0,
        "Raw Entry Price" | "Entry Price" | "Raw Exit Price" | "Exit Price" => 12.0,
        "MAE" | "MFE" => 9.0,
        "Spot P&L %" | "CE P&L %" | "PE P&L %" => 10.0,
        "Exit Reason" | "Expiry" => 12.0 + 2.0 * (key == "Exit Reason") as i32 as f64,
        "Midcap Entry Spot" | "Midcap Exit Spot" | "Midcap No Of Days" => 15.0,
        "Midcap Spot P&L" | "Midcap Hypo P&L" => 14.0,
        "Midcap Spot P&L %" | "Midcap Hypo P&L %" => 15.0,
        "Midcap Rollover Cost %" => 18.0,
        "Midcap MAE" | "Midcap MFE" => 12.0,
        "Combined Net P&L" | "Combined Net P&L %" => 16.0,
        "Combined Cumulative" => 17.0,
        "Combined Peak" => 13.0,
        "Combined DD" | "Combined %DD" => 12.0,
        "Combined Net MAE 1" | "Combined Net MAE 2" => 16.0,
        "Combined Final MAE" => 15.0,
        "Combined Lowest NAV" => 16.0,
        "Combined Actual Live DD" => 18.0,
        _ => 10.0,
    }
}

fn num_fmt(key: &str, x: f64) -> &'static str {
    if TRUE_PCT.contains(&key) {
        "0.00%"
    } else if MAE_SET.contains(&key) {
        "#,##0.0000"
    } else if x.fract() == 0.0 {
        "0"
    } else {
        "#,##0.00"
    }
}

fn write_trade_sheet(
    wb: &mut Workbook,
    rows: &[TradeLegRow],
    aggs: &[Agg],
    midcap: bool,
    has_ce: bool,
    has_pe: bool,
) -> Result<()> {
    use std::collections::HashMap;
    let ws = wb.add_worksheet();
    ws.set_name("Trade Sheet")?;
    ws.set_freeze_panes(1, 0)?;

    let has_spot_adj = rows
        .iter()
        .any(|r| r.raw_entry_x100 != r.entry_x100 || r.raw_exit_x100 != r.exit_x100);

    // Dynamic column order (mirrors `_build_key_order`). With Midcap the NIFTY
    // trade-level columns are dropped and replaced by the Combined block.
    let mut keys: Vec<&str> = vec![
        "Trade", "Leg", "Index", "Entry Date", "Entry Time", "Exit Date", "Exit Time", "Expiry",
        "Entry Spot", "Exit Spot", "Spot P&L", "Spot P&L %", "Type", "Strike", "B/S", "Qty",
    ];
    if has_spot_adj {
        keys.push("Raw Entry Price");
    }
    keys.push("Entry Price");
    if has_spot_adj {
        keys.push("Raw Exit Price");
    }
    keys.extend(["Exit Price", "MAE", "MFE"]);
    if !midcap {
        keys.extend(["Net MAE 1", "Net MAE 2", "Final MAE"]);
    }
    if has_ce {
        keys.extend(["CE P&L", "CE P&L %"]);
    }
    if has_pe {
        keys.extend(["PE P&L", "PE P&L %"]);
    }
    if !midcap {
        keys.extend([
            "Net P&L", "% P&L", "Cumulative", "Peak", "DD", "%DD", "Lowest NAV", "Actual Live DD",
        ]);
    } else {
        keys.extend([
            "Midcap Entry Spot", "Midcap Exit Spot", "Midcap Spot P&L", "Midcap Spot P&L %",
            "Midcap No Of Days", "Midcap Rollover Cost %", "Midcap Hypo P&L", "Midcap Hypo P&L %",
            "Midcap MAE", "Midcap MFE", "Combined Net P&L", "Combined Net P&L %",
            "Combined Cumulative", "Combined Peak", "Combined DD", "Combined %DD",
            "Combined Net MAE 1", "Combined Net MAE 2", "Combined Final MAE", "Combined Lowest NAV",
            "Combined Actual Live DD",
        ]);
    }
    keys.push("Exit Reason");

    for (ci, key) in keys.iter().enumerate() {
        ws.set_column_width(ci as u16, col_width(key))?;
    }

    // Header row.
    ws.set_row_height(0, 22.0)?;
    let hf = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_font_name(FONT)
        .set_font_color(WHITE)
        .set_background_color(HEADER)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(BORDER);
    for (ci, key) in keys.iter().enumerate() {
        ws.write_string_with_format(0, ci as u16, *key, &hf)?;
    }

    // Keyed by NODE (trade_id, segment): each spot-adjust segment is its own trade.
    let agg_by_node: HashMap<(u32, u32), &Agg> =
        aggs.iter().map(|a| ((a.trade_id, a.segment), a)).collect();

    // Leg rows, chronologically; trade-level cols on the first leg of each node.
    let mut order: Vec<&TradeLegRow> = rows.iter().collect();
    order.sort_by(|a, b| {
        a.entry_date
            .cmp(&b.entry_date)
            .then(a.trade_id.cmp(&b.trade_id))
            .then(a.segment.cmp(&b.segment))
            .then(a.leg_id.cmp(&b.leg_id))
    });

    let mut written: std::collections::HashSet<(u32, u32)> = std::collections::HashSet::new();
    for (ri, lr) in (1u32..).zip(order) {
        let node = (lr.trade_id, lr.segment);
        let first = written.insert(node);
        let a = agg_by_node.get(&node).copied();
        let seq = a.map(|a| a.seq).unwrap_or(lr.trade_id as usize);
        let band_white = ri % 2 == 1; // first data row ri=1 → odd → white (py ri=2 even→white)
        let bg = if band_white { WHITE } else { ALT_ROW };
        ws.set_row_height(ri, 18.0)?;

        for (ci, key) in keys.iter().enumerate() {
            let cell = trade_cell(key, lr, seq, first, a);
            render_trade_cell(ws, ri, ci as u16, key, cell, bg, a, first)?;
        }
    }
    Ok(())
}

fn trade_cell(key: &str, lr: &TradeLegRow, seq: usize, first: bool, a: Option<&Agg>) -> Cell {
    if is_trade_level(key) && !first {
        return Cell::Blank;
    }
    match key {
        "Trade" | "Index" => Cell::N(seq as f64),
        "Leg" => Cell::N(lr.leg_id as f64),
        "Entry Date" => Cell::Date(lr.entry_date),
        "Entry Time" => Cell::T(hhmm(lr.entry_minute)),
        "Exit Date" => Cell::Date(lr.exit_date),
        "Exit Time" => Cell::T(hhmm(lr.exit_minute)),
        "Expiry" => Cell::Date(lr.expiry),
        "Entry Spot" => Cell::N(lr.entry_spot_x100 as f64 / 100.0),
        "Exit Spot" => Cell::N(lr.exit_spot_x100 as f64 / 100.0),
        "Spot P&L" => {
            if first {
                a.map(|a| Cell::N(a.spot_pnl)).unwrap_or(Cell::Blank)
            } else {
                Cell::Blank
            }
        }
        "Spot P&L %" => {
            if first {
                a.map(|a| Cell::N(a.spot_pct_frac)).unwrap_or(Cell::Blank)
            } else {
                Cell::Blank
            }
        }
        "Type" => Cell::T(match lr.opt {
            idata::OptType::Ce => "CE".into(),
            idata::OptType::Pe => "PE".into(),
        }),
        "Strike" => Cell::N(lr.strike_x100 as f64 / 100.0),
        "B/S" => Cell::T(match lr.side {
            idata::PosSide::Buy => "B".into(),
            idata::PosSide::Sell => "S".into(),
        }),
        "Qty" => Cell::N(lr.qty as f64),
        "Raw Entry Price" => Cell::N(lr.raw_entry_x100 as f64 / 100.0),
        "Entry Price" => Cell::N(lr.entry_x100 as f64 / 100.0),
        "Raw Exit Price" => Cell::N(lr.raw_exit_x100 as f64 / 100.0),
        "Exit Price" => Cell::N(lr.exit_x100 as f64 / 100.0),
        "MAE" => Cell::N(lr.mae_pct),
        "MFE" => Cell::N(lr.mfe_pct),
        "CE P&L" => {
            if matches!(lr.opt, idata::OptType::Ce) {
                Cell::N(lr.net_pnl_x100 as f64 / 100.0)
            } else {
                Cell::Blank
            }
        }
        "CE P&L %" => {
            if matches!(lr.opt, idata::OptType::Ce) && lr.entry_spot_x100 != 0 {
                Cell::N((lr.net_pnl_x100 as f64 / 100.0) / (lr.entry_spot_x100 as f64 / 100.0))
            } else {
                Cell::Blank
            }
        }
        "PE P&L" => {
            if matches!(lr.opt, idata::OptType::Pe) {
                Cell::N(lr.net_pnl_x100 as f64 / 100.0)
            } else {
                Cell::Blank
            }
        }
        "PE P&L %" => {
            if matches!(lr.opt, idata::OptType::Pe) && lr.entry_spot_x100 != 0 {
                Cell::N((lr.net_pnl_x100 as f64 / 100.0) / (lr.entry_spot_x100 as f64 / 100.0))
            } else {
                Cell::Blank
            }
        }
        "Exit Reason" => Cell::T(crate::reason_str(lr.exit_reason).into()),
        _ => match a {
            None => Cell::Blank,
            Some(a) => match key {
                // NIFTY trade-level (non-overlay sheet).
                "Net MAE 1" => Cell::N(a.nifty_nm1),
                "Net MAE 2" => Cell::N(a.nifty_nm2),
                "Final MAE" => Cell::N(a.nifty_final_mae),
                "Net P&L" => Cell::N(a.nifty_net),
                "% P&L" => Cell::N(a.nifty_pct),
                "Cumulative" => Cell::N(a.nifty_cum),
                "Peak" => Cell::N(a.nifty_peak),
                "DD" => Cell::N(a.nifty_dd),
                "%DD" => Cell::N(a.nifty_pct_dd_frac),
                "Lowest NAV" => Cell::N(a.nifty_lowest_nav),
                "Actual Live DD" => Cell::N(a.nifty_live_dd),
                "Midcap Entry Spot" => Cell::N(a.mid_entry_spot),
                "Midcap Exit Spot" => Cell::N(a.mid_exit_spot),
                "Midcap Spot P&L" => Cell::N(a.mid_spot_pnl),
                "Midcap Spot P&L %" => Cell::N(a.mid_spot_pct),
                "Midcap No Of Days" => Cell::N(a.mid_days as f64),
                "Midcap Rollover Cost %" => Cell::N(a.mid_rollover_pct),
                "Midcap Hypo P&L" => Cell::N(a.mid_hypo_pnl),
                "Midcap Hypo P&L %" => Cell::N(a.mid_hypo_pnl_pct),
                "Midcap MAE" => Cell::N(a.mid_mae),
                "Midcap MFE" => Cell::N(a.mid_mfe),
                "Combined Net P&L" => Cell::N(a.comb_net),
                "Combined Net P&L %" => Cell::N(a.comb_net_pct),
                "Combined Cumulative" => Cell::N(a.comb_cum),
                "Combined Peak" => Cell::N(a.comb_peak),
                "Combined DD" => Cell::N(a.comb_dd),
                "Combined %DD" => Cell::N(a.comb_pct_dd),
                "Combined Net MAE 1" => Cell::N(a.comb_nm1),
                "Combined Net MAE 2" => Cell::N(a.comb_nm2),
                "Combined Final MAE" => Cell::N(a.comb_final_mae),
                "Combined Lowest NAV" => Cell::N(a.comb_lowest_nav),
                "Combined Actual Live DD" => Cell::N(a.comb_live_dd),
                _ => Cell::Blank,
            },
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn render_trade_cell(
    ws: &mut Worksheet,
    r: u32,
    c: u16,
    key: &str,
    cell: Cell,
    bg: Color,
    a: Option<&Agg>,
    first: bool,
) -> Result<()> {
    // The P&L columns are bold green/red on a tinted fill (first leg only):
    // Combined Net P&L/% with Midcap, plain Net P&L/% P&L without.
    let pnl_color_val = match key {
        "Combined Net P&L" | "Combined Net P&L %" => a.map(|a| a.comb_net),
        "Net P&L" | "% P&L" => a.map(|a| a.nifty_net),
        _ => None,
    };
    match cell {
        Cell::Blank => {
            ws.write_string_with_format(r, c, "", &bordered().set_background_color(bg))?;
        }
        Cell::Date(d) => {
            let f = Format::new()
                .set_font_size(10)
                .set_font_name(FONT)
                .set_align(FormatAlign::Left)
                .set_background_color(bg)
                .set_border(FormatBorder::Thin)
                .set_border_color(BORDER)
                .set_num_format("dd-mm-yyyy");
            ws.write_datetime_with_format(r, c, to_xdt(d)?, &f)?;
        }
        Cell::T(s) => {
            let f = Format::new()
                .set_font_size(10)
                .set_font_name(FONT)
                .set_align(FormatAlign::Left)
                .set_background_color(bg)
                .set_border(FormatBorder::Thin)
                .set_border_color(BORDER);
            ws.write_string_with_format(r, c, &s, &f)?;
        }
        Cell::N(x) => {
            let mut f = Format::new()
                .set_font_size(10)
                .set_font_name(FONT)
                .set_align(FormatAlign::Left)
                .set_border(FormatBorder::Thin)
                .set_border_color(BORDER)
                .set_num_format(num_fmt(key, x));
            if let (Some(cn), true) = (pnl_color_val, first) {
                f = f.set_bold().set_font_color(gv(cn)).set_background_color(if cn >= 0.0 {
                    GREEN_BG
                } else {
                    RED_BG
                });
            } else {
                f = f.set_background_color(bg);
            }
            ws.write_number_with_format(r, c, x, &f)?;
        }
    }
    Ok(())
}

/// Convert a `NaiveDate` to an Excel date serial for real (formula-friendly)
/// date cells.
fn to_xdt(d: NaiveDate) -> Result<rust_xlsxwriter::ExcelDateTime> {
    use chrono::Datelike;
    Ok(rust_xlsxwriter::ExcelDateTime::from_ymd(d.year() as u16, d.month() as u8, d.day() as u8)?)
}

// ── Sheet 2: Summary ─────────────────────────────────────────────────────────

fn write_summary_sheet(
    wb: &mut Workbook,
    symbol: &str,
    aggs: &[Agg],
    overlay: Option<&Overlay>,
    midcap: bool,
    has_ce: bool,
    has_pe: bool,
) -> Result<()> {
    let ws = wb.add_worksheet();
    ws.set_name("Summary")?;
    for (c, w) in [(0u16, 30.0), (1, 20.0), (2, 12.0), (3, 30.0), (4, 20.0)] {
        ws.set_column_width(c, w)?;
    }
    // Per-trade P&L / NAV selectors: Combined when Midcap is on, else NIFTY.
    let gp = |a: &Agg| if midcap { a.comb_net_pct } else { a.nifty_pct };
    let gn = |a: &Agg| if midcap { a.comb_net } else { a.nifty_net };
    let gc = |a: &Agg| if midcap { a.comb_cum } else { a.nifty_cum };
    let gfmae = |a: &Agg| if midcap { a.comb_final_mae } else { a.nifty_final_mae };
    let gldd = |a: &Agg| if midcap { a.comb_live_dd } else { a.nifty_live_dd };
    let gpctdd = |a: &Agg| if midcap { a.comb_pct_dd } else { a.nifty_pct_dd_frac * 100.0 };

    // ── Stats from combined per-trade values ────────────────────────────────
    let (mut sum_pct, mut sum_pos, mut sum_neg) = (0.0, 0.0, 0.0);
    let (mut win, mut loss, mut total) = (0u32, 0u32, 0u32);
    let (mut sum_net, mut max_net, mut min_net) = (0.0, f64::NEG_INFINITY, f64::INFINITY);
    let mut final_cum = 100.0;
    // CAGR basis (per user spec): grow from the FIRST trade's NAV to the last,
    // and from the first entry spot to the last exit spot, over a 365-day year.
    let mut first_cum: Option<f64> = None;
    let mut first_entry_spot: Option<f64> = None;
    let mut last_exit_spot = 0.0;
    let (mut ce_sum, mut pe_sum) = (0.0, 0.0);
    let (mut ce_pct, mut pe_pct, mut spot_pct) = (0.0, 0.0, 0.0);
    let mut spot_sum = 0.0;
    let (mut min_entry, mut max_exit): (Option<NaiveDate>, Option<NaiveDate>) = (None, None);
    for a in aggs {
        ce_sum += a.ce_pnl;
        pe_sum += a.pe_pnl;
        ce_pct += a.ce_pct_frac;
        pe_pct += a.pe_pct_frac;
        spot_pct += a.spot_pct_frac;
        let (p, n) = (gp(a), gn(a));
        if p.is_finite() {
            sum_pct += p;
            total += 1;
            if p > 0.0 {
                sum_pos += p;
                win += 1;
            } else if p < 0.0 {
                sum_neg += p;
                loss += 1;
            }
        }
        if n.is_finite() {
            sum_net += n;
            max_net = max_net.max(n);
            min_net = min_net.min(n);
            spot_sum += a.spot_pnl;
        }
        if gc(a).is_finite() {
            if first_cum.is_none() {
                first_cum = Some(gc(a));
            }
            final_cum = gc(a);
        }
        if a.nifty_entry_spot > 0.0 && a.nifty_exit_spot > 0.0 {
            if first_entry_spot.is_none() {
                first_entry_spot = Some(a.nifty_entry_spot);
            }
            last_exit_spot = a.nifty_exit_spot;
        }
        min_entry = Some(min_entry.map_or(a.entry_date, |d| d.min(a.entry_date)));
        max_exit = Some(max_exit.map_or(a.exit_date, |d| d.max(a.exit_date)));
    }
    if !max_net.is_finite() {
        max_net = 0.0;
    }
    if !min_net.is_finite() {
        min_net = 0.0;
    }
    let avg_win = if win > 0 { sum_pos / win as f64 } else { 0.0 };
    let avg_loss = if loss > 0 { sum_neg / loss as f64 } else { 0.0 };
    let win_rate = if total > 0 { win as f64 / total as f64 * 100.0 } else { 0.0 };
    let loss_rate = if total > 0 { loss as f64 / total as f64 * 100.0 } else { 0.0 };
    let avg_net = if total > 0 { sum_net / total as f64 } else { 0.0 };
    let avg_pct = if total > 0 { sum_pct / total as f64 } else { 0.0 };
    let expectancy = if avg_loss != 0.0 {
        ((win_rate / 100.0) * avg_win - (loss_rate / 100.0) * avg_loss.abs()) / avg_loss.abs()
    } else {
        0.0
    };
    // Calendar days spanned by the backtest (first entry → last exit), 365-day year.
    let days = match (min_entry, max_exit) {
        (Some(e), Some(x)) => (x - e).num_days() as f64,
        _ => 0.0,
    };
    // CAGR (Options): grow from the first trade's NAV to the last; CAGR (Spot):
    // grow from the first entry spot to the last exit spot. Exponent 365/days.
    let opt_cagr = match first_cum {
        Some(fc) if days > 0.0 && fc > 0.0 && final_cum > 0.0 => {
            ((final_cum / fc).powf(365.0 / days) - 1.0) * 100.0
        }
        _ => 0.0,
    };
    let spot_cagr = match first_entry_spot {
        Some(fs) if days > 0.0 && fs > 0.0 && last_exit_spot > 0.0 => {
            ((last_exit_spot / fs).powf(365.0 / days) - 1.0) * 100.0
        }
        _ => 0.0
    };

    // Combined Max DD / streaks / DD period from the combined NAV.
    let mut c_peak = 100.0;
    let mut worst_dd = 0.0;
    let (mut worst_peak, mut worst_trough, mut peak_dt): (Option<NaiveDate>, Option<NaiveDate>, Option<NaiveDate>) =
        (None, None, None);
    let (mut win_run, mut loss_run, mut mx_win, mut mx_loss) = (0u32, 0u32, 0u32, 0u32);
    for a in aggs {
        let cp = gp(a);
        if cp.is_finite() {
            if cp > 0.0 {
                win_run += 1;
                loss_run = 0;
                mx_win = mx_win.max(win_run);
            } else if cp < 0.0 {
                loss_run += 1;
                win_run = 0;
                mx_loss = mx_loss.max(loss_run);
            }
        }
        let cc = gc(a);
        if cc.is_finite() {
            if cc >= c_peak {
                c_peak = cc;
                peak_dt = Some(a.exit_date);
            } else {
                let dd = if c_peak != 0.0 { (cc / c_peak - 1.0) * 100.0 } else { 0.0 };
                if dd < worst_dd {
                    worst_dd = dd;
                    worst_peak = peak_dt;
                    worst_trough = Some(a.exit_date);
                }
            }
        }
    }
    let max_dd_pct = worst_dd;
    let (mdd_dur, mdd_start, mdd_end) = match (worst_peak, worst_trough) {
        (Some(p), Some(t)) => ((t - p).num_days(), p.format("%Y-%m-%d").to_string(), t.format("%Y-%m-%d").to_string()),
        _ => (0, String::new(), String::new()),
    };
    let car_mdd = if max_dd_pct != 0.0 { (opt_cagr / 100.0) / max_dd_pct.abs() } else { 0.0 };
    let scp = spot_pct * 100.0;
    let roi_pct = if scp != 0.0 { sum_pct / scp.abs() } else { 0.0 };

    // Live DD & outliers (Combined or NIFTY per `midcap`).
    let pcts: Vec<f64> = aggs.iter().map(gp).collect();
    let n = pcts.len();
    let mut idx_desc: Vec<usize> = (0..n).collect();
    idx_desc.sort_by(|&i, &j| pcts[j].partial_cmp(&pcts[i]).unwrap_or(std::cmp::Ordering::Equal));
    let p_at = |rank: usize| if rank < n { pcts[idx_desc[rank]] } else { 0.0 };
    let nth = |rank: usize| if rank <= n && rank > 0 { pcts[idx_desc[n - rank]] } else { 0.0 };
    let p1 = p_at(0);
    let p2 = if n > 1 { p1 + p_at(1) } else { p1 };
    let p3 = if n > 2 { p2 + p_at(2) } else { p2 };
    let n1 = if n > 0 { nth(1) } else { 0.0 };
    let n2 = if n > 1 { n1 + nth(2) } else { n1 };
    let n3 = if n > 2 { n2 + nth(3) } else { n2 };
    let total_pct: f64 = pcts.iter().sum();
    let pct_no_o1 = total_pct - p1 - n1;
    let pct_no_o2 = total_pct - p2 - n2;
    let pct_no_o3 = total_pct - p3 - n3;

    let ldd_exc = |top: usize, bot: usize| -> (f64, f64) {
        let mut excl: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for &i in idx_desc.iter().take(top) {
            excl.insert(i);
        }
        for &i in idx_desc.iter().skip(n.saturating_sub(bot)) {
            excl.insert(i);
        }
        let (mut cum, mut peak, mut prev_cum) = (100.0_f64, 100.0_f64, 100.0_f64);
        let mut prev_peak: f64;
        let mut ldds: Vec<f64> = Vec::new();
        for (i, a) in aggs.iter().enumerate() {
            if excl.contains(&i) {
                continue;
            }
            prev_peak = peak;
            cum *= 1.0 + gp(a) / 100.0;
            peak = peak.max(cum);
            if prev_peak != 0.0 {
                let lowest = (prev_cum * (1.0 + gfmae(a) / 100.0) * 100.0).round() / 100.0;
                ldds.push(((lowest / prev_peak - 1.0) * 10000.0).round() / 100.0);
            }
            prev_cum = cum;
        }
        if ldds.is_empty() {
            (0.0, 0.0)
        } else {
            let mn = ldds.iter().cloned().fold(f64::INFINITY, f64::min);
            let avg = ldds.iter().sum::<f64>() / ldds.len() as f64;
            ((mn * 100.0).round() / 100.0, (avg * 100.0).round() / 100.0)
        }
    };
    let all_ldd: Vec<f64> = aggs.iter().map(gldd).filter(|v| v.is_finite()).collect();
    let live_dd_min = all_ldd.iter().cloned().fold(f64::INFINITY, f64::min);
    let live_dd_min = if live_dd_min.is_finite() { live_dd_min } else { 0.0 };
    let live_dd_avg = if all_ldd.is_empty() { 0.0 } else { all_ldd.iter().sum::<f64>() / all_ldd.len() as f64 };
    let o1 = ldd_exc(1, 1);
    let o2 = ldd_exc(2, 2);
    let o3 = ldd_exc(3, 3);
    let car_mdd_live = if live_dd_min != 0.0 { (opt_cagr / 100.0) / live_dd_min.abs() } else { 0.0 };

    // ── Rendering helpers ───────────────────────────────────────────────────
    let mut r: u32 = 0;
    title(ws, r, "  BACKTEST SUMMARY REPORT")?;
    r += 1;
    // subtitle
    {
        let f = Format::new()
            .set_font_size(10)
            .set_font_name(FONT)
            .set_font_color(SUB_GREY)
            .set_background_color(SUBHDR_BG)
            .set_align(FormatAlign::Center);
        let sub = if midcap {
            format!("{symbol} + Midcap Overlay")
        } else {
            format!("{symbol} Backtest")
        };
        ws.merge_range(r, 0, r, 4, &sub, &f)?;
        ws.set_row_height(r, 16.0)?;
    }
    r += 2; // leave a blank row (py jumps r=2→4)

    section(ws, r, "PERFORMANCE OVERVIEW")?;
    r += 1;
    kv(ws, r, "A", "Overall Profit", &fmt_pct(sum_pct), false, Some(gv(sum_pct)))?;
    kv(ws, r, "D", "No. of Trades", &format!("{total}"), false, Some(DARK))?;
    r += 1;
    kv(ws, r, "A", "Win %", &format!("{win_rate:.2}%"), true, Some(GREEN_TX))?;
    kv(ws, r, "D", "Loss %", &format!("{loss_rate:.2}%"), true, Some(RED_TX))?;
    r += 1;
    kv(ws, r, "A", "Avg Profit on Winners", &format!("{avg_win:.2}%"), false, Some(GREEN_TX))?;
    kv(ws, r, "D", "Avg Loss on Losers", &format!("{avg_loss:.2}%"), false, Some(RED_TX))?;
    r += 1;
    let sgn = if avg_net >= 0.0 { "+" } else { "" };
    kv(ws, r, "A", "Avg Profit per Trade", &format!("{sgn}{avg_net:.2}"), true, Some(gv(avg_net)))?;
    kv(ws, r, "D", "Expectancy Ratio", &format!("{expectancy:.4}"), true, Some(gv(expectancy)))?;
    r += 1;
    let sgnp = if avg_pct >= 0.0 { "+" } else { "" };
    kv(ws, r, "A", "Net P/L Avg %", &format!("{sgnp}{avg_pct:.4}%"), false, Some(gv(avg_pct)))?;
    r += 1;
    kv(ws, r, "A", "Max Profit (Single Trade)", &thousands(max_net, 2), false, Some(GREEN_TX))?;
    kv(ws, r, "D", "Max Loss (Single Trade)", &thousands(min_net, 2), false, Some(RED_TX))?;
    r += 1;
    kv(ws, r, "A", "CAGR (Options)", &fmt_pct(opt_cagr), true, Some(gv(opt_cagr)))?;
    kv(ws, r, "D", "CAGR (Spot)", &fmt_pct(spot_cagr), true, Some(gv(spot_cagr)))?;
    r += 2;

    // ROI vs Spot + Type rows
    hdr_cell(ws, r, 0, "Type")?;
    hdr_cell(ws, r, 1, "Sum")?;
    hdr_cell(ws, r, 2, "%")?;
    ws.merge_range(r, 3, r, 4, "ROI vs Spot", &hdr_fmt())?;
    ws.set_row_height(r, 20.0)?;
    let spot_row = r;
    r += 1;
    {
        // With Midcap, ROI vs Spot is the raw Combined%/Spot% ratio; otherwise a percent.
        let mut f = Format::new()
            .set_bold()
            .set_font_size(11)
            .set_font_name(FONT)
            .set_font_color(gv(roi_pct))
            .set_background_color(WHITE)
            .set_align(FormatAlign::Center)
            .set_border(FormatBorder::Thin)
            .set_border_color(BORDER);
        ws.merge_range(spot_row + 1, 3, spot_row + 1, 4, "", &f)?;
        if midcap {
            f = f.set_num_format("General");
            ws.write_number_with_format(spot_row + 1, 3, roi_pct, &f)?;
        } else {
            ws.write_string_with_format(spot_row + 1, 3, fmt_pct(roi_pct), &f)?;
        }
    }

    let mode_lbl = overlay.map(|o| if o.midcap_mode_hypo { "Hypothetical Future" } else { "Spot" }).unwrap_or("Hypothetical Future");
    let mc_sym = overlay
        .map(|o| if o.midcap_symbol.is_empty() { "NIFTYMIDCAP100" } else { o.midcap_symbol.as_str() })
        .unwrap_or("NIFTYMIDCAP100");
    let nifty_prefix = nifty_prefix(has_ce, has_pe);
    type_row(ws, r, "Spot P&L", spot_sum, Some(spot_pct * 100.0))?;
    r += 1;
    if has_ce {
        type_row(ws, r, "CE P&L", ce_sum, Some(ce_pct * 100.0))?;
        r += 1;
    }
    if has_pe {
        type_row(ws, r, "PE P&L", pe_sum, Some(pe_pct * 100.0))?;
        r += 1;
    }
    if has_ce && has_pe {
        type_row(ws, r, "CE + PE P&L", ce_sum + pe_sum, Some((ce_pct + pe_pct) * 100.0))?;
        r += 1;
    }
    if midcap {
        // Midcap leg + Combined Type rows.
        let mid_leg_sum: f64 = aggs.iter().map(|a| a.mid_hypo_pnl).sum();
        let mid_leg_pct: f64 = aggs.iter().map(|a| a.mid_hypo_pnl_pct).sum();
        let comb_sum: f64 = aggs.iter().map(|a| a.comb_net).sum();
        type_row(ws, r, &format!("{mc_sym} {mode_lbl} P&L"), mid_leg_sum, Some(mid_leg_pct))?;
        r += 1;
        type_row(ws, r, &format!("{nifty_prefix} + {mc_sym} {mode_lbl} P&L"), comb_sum, Some(sum_pct))?;
        r += 1;
    }
    type_row(ws, r, "Net P&L", sum_net, Some(sum_pct))?;
    r += 2;

    section(ws, r, "RISK METRICS")?;
    r += 1;
    kv(ws, r, "A", "Max Drawdown", &format!("{max_dd_pct:.2}%"), false, Some(RED_TX))?;
    let dur_s = if mdd_dur != 0 { mdd_dur.to_string() } else { "—".into() };
    kv(ws, r, "D", "Max DD Days", &dur_s, false, Some(RED_TX))?;
    r += 1;
    let dd_period = if !mdd_start.is_empty() && !mdd_end.is_empty() {
        format!("{mdd_start}  →  {mdd_end}")
    } else {
        "—".into()
    };
    {
        let f = Format::new()
            .set_bold()
            .set_font_size(10)
            .set_font_name(FONT)
            .set_font_color(RED_TX)
            .set_background_color(RED_BG)
            .set_align(FormatAlign::Center)
            .set_border(FormatBorder::Thin)
            .set_border_color(BORDER);
        ws.merge_range(r, 0, r, 4, &format!("Drawdown Period:  {dd_period}"), &f)?;
        ws.set_row_height(r, 18.0)?;
    }
    r += 1;
    kv(ws, r, "A", "Return / MaxDD", &format!("{car_mdd:.4}"), true, Some(gv(car_mdd)))?;
    r += 2;

    section(ws, r, "CONSISTENCY & STREAKS")?;
    r += 1;
    kv(ws, r, "A", "Max Win Streak", &format!("{mx_win} trades"), false, Some(GREEN_TX))?;
    kv(ws, r, "D", "Max Losing Streak", &format!("{mx_loss} trades"), false, Some(RED_TX))?;
    r += 2;

    // ── Monthly returns (points Net P&L, and % Net P&L) ─────────────────────
    r = monthly_tables(ws, r, aggs, &gn, &gp, &gpctdd)?;

    section(ws, r, "LIVE DD & OUTLIER ANALYSIS")?;
    r += 1;
    kv(ws, r, "A", "Actual Live DD (min)", &format!("{live_dd_min:.2}%"), false, Some(RED_TX))?;
    kv(ws, r, "D", "Avg Actual Live DD", &format!("{live_dd_avg:.2}%"), false, Some(RED_TX))?;
    r += 1;
    kv(ws, r, "A", "CAR/MDD (Booked)", &format!("{car_mdd:.4}"), true, Some(gv(car_mdd)))?;
    kv(ws, r, "D", "CAR/MDD Live", &format!("{car_mdd_live:.4}"), true, Some(gv(car_mdd_live)))?;
    r += 2;
    for (k, (pv, nv, lo)) in [(1, (p1, n1, o1)), (2, (p2, n2, o2)), (3, (p3, n3, o3))] {
        kv(ws, r, "A", &format!("+ve Outlier {k}"), &fmt_pct(pv), false, Some(GREEN_TX))?;
        kv(ws, r, "D", &format!("-ve Outlier {k}"), &fmt_pct(nv), false, Some(RED_TX))?;
        r += 1;
        kv(ws, r, "A", &format!("Actual Live DD Without Outlier {k}"), &format!("{:.2}%", lo.0), true, Some(RED_TX))?;
        kv(ws, r, "D", &format!("Avg Actual Live DD Without Outlier {k}"), &format!("{:.2}%", lo.1), true, Some(RED_TX))?;
        r += 1;
    }
    r += 1;
    let base = if midcap {
        format!("{nifty_prefix} + {mc_sym} {mode_lbl} P&L %")
    } else {
        "CE + PE + P&L %".to_string()
    };
    for (si, (label, val)) in [
        (format!("{base} Without Top 1 Outliers"), pct_no_o1),
        (format!("{base} Without Top 2 Outliers"), pct_no_o2),
        (format!("{base} Without Top 3 Outliers"), pct_no_o3),
    ]
    .into_iter()
    .enumerate()
    {
        let lbg = if si % 2 == 0 { LABEL_BG } else { ALT_ROW };
        let vbg = if si % 2 == 0 { WHITE } else { ALT_ROW };
        let lf = Format::new()
            .set_bold()
            .set_font_size(10)
            .set_font_name(FONT)
            .set_font_color(DARK2)
            .set_background_color(lbg)
            .set_align(FormatAlign::Left)
            .set_border(FormatBorder::Thin)
            .set_border_color(BORDER);
        ws.merge_range(r, 0, r, 3, &label, &lf)?;
        let vf = Format::new()
            .set_bold()
            .set_font_size(10)
            .set_font_name(FONT)
            .set_font_color(gv(val))
            .set_background_color(vbg)
            .set_align(FormatAlign::Center)
            .set_border(FormatBorder::Thin)
            .set_border_color(BORDER);
        ws.write_string_with_format(r, 4, fmt_pct(val), &vf)?;
        ws.set_row_height(r, 18.0)?;
        r += 1;
    }

    Ok(())
}

fn nifty_prefix(has_ce: bool, has_pe: bool) -> String {
    let mut parts = vec![];
    if has_ce {
        parts.push("CE");
    }
    if has_pe {
        parts.push("PE");
    }
    if parts.is_empty() {
        "NIFTY".into()
    } else {
        parts.join(" + ")
    }
}

fn title(ws: &mut Worksheet, r: u32, text: &str) -> Result<()> {
    let f = Format::new()
        .set_bold()
        .set_font_size(13)
        .set_font_name(FONT)
        .set_font_color(WHITE)
        .set_background_color(NAVY)
        .set_align(FormatAlign::Center);
    ws.merge_range(r, 0, r, 4, text, &f)?;
    ws.set_row_height(r, 26.0)?;
    Ok(())
}

fn section(ws: &mut Worksheet, r: u32, text: &str) -> Result<()> {
    let f = Format::new()
        .set_bold()
        .set_font_size(11)
        .set_font_name(FONT)
        .set_font_color(WHITE)
        .set_background_color(SECTION)
        .set_align(FormatAlign::Left);
    ws.merge_range(r, 0, r, 4, &format!("  {text}"), &f)?;
    ws.set_row_height(r, 20.0)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn kv(
    ws: &mut Worksheet,
    r: u32,
    col: &str,
    label: &str,
    value: &str,
    alt: bool,
    val_color: Option<Color>,
) -> Result<()> {
    let c0 = if col == "A" { 0 } else { 3 };
    let lf = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_font_name(FONT)
        .set_font_color(DARK2)
        .set_background_color(if alt { ALT_ROW } else { LABEL_BG })
        .set_align(FormatAlign::Left)
        .set_border(FormatBorder::Thin)
        .set_border_color(BORDER);
    ws.write_string_with_format(r, c0, label, &lf)?;
    let vf = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_font_name(FONT)
        .set_font_color(val_color.unwrap_or(DARK))
        .set_background_color(if alt { ALT_ROW } else { WHITE })
        .set_align(FormatAlign::Left)
        .set_border(FormatBorder::Thin)
        .set_border_color(BORDER);
    ws.write_string_with_format(r, c0 + 1, value, &vf)?;
    ws.set_row_height(r, 18.0)?;
    Ok(())
}

fn hdr_fmt() -> Format {
    Format::new()
        .set_bold()
        .set_font_size(10)
        .set_font_name(FONT)
        .set_font_color(WHITE)
        .set_background_color(HEADER)
        .set_align(FormatAlign::Center)
        .set_border(FormatBorder::Thin)
        .set_border_color(BORDER)
}

fn hdr_cell(ws: &mut Worksheet, r: u32, c: u16, txt: &str) -> Result<()> {
    ws.write_string_with_format(r, c, txt, &hdr_fmt())?;
    Ok(())
}

fn type_row(ws: &mut Worksheet, r: u32, label: &str, value: f64, pct: Option<f64>) -> Result<()> {
    let lf = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_font_name(FONT)
        .set_font_color(DARK2)
        .set_background_color(LABEL_BG)
        .set_align(FormatAlign::Left)
        .set_border(FormatBorder::Thin)
        .set_border_color(BORDER);
    ws.write_string_with_format(r, 0, label, &lf)?;
    let vf = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_font_name(FONT)
        .set_font_color(gv(value))
        .set_background_color(WHITE)
        .set_align(FormatAlign::Left)
        .set_border(FormatBorder::Thin)
        .set_border_color(BORDER);
    ws.write_string_with_format(r, 1, thousands(value, 2), &vf)?;
    if let Some(p) = pct {
        let sgn = if p >= 0.0 { "+" } else { "" };
        let pf = Format::new()
            .set_bold()
            .set_font_size(10)
            .set_font_name(FONT)
            .set_font_color(gv(p))
            .set_background_color(WHITE)
            .set_align(FormatAlign::Left)
            .set_border(FormatBorder::Thin)
            .set_border_color(BORDER);
        ws.write_string_with_format(r, 2, format!("{sgn}{p:.2}%"), &pf)?;
    }
    ws.set_row_height(r, 18.0)?;
    Ok(())
}

fn monthly_tables(
    ws: &mut Worksheet,
    mut r: u32,
    aggs: &[Agg],
    gn: &dyn Fn(&Agg) -> f64,
    gp: &dyn Fn(&Agg) -> f64,
    gpctdd: &dyn Fn(&Agg) -> f64,
) -> Result<u32> {
    use chrono::Datelike;
    use std::collections::BTreeMap;
    let months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let mut by_net: BTreeMap<i32, [f64; 12]> = BTreeMap::new();
    let mut by_pct: BTreeMap<i32, [f64; 12]> = BTreeMap::new();
    let mut by_dd: BTreeMap<i32, f64> = BTreeMap::new();
    for a in aggs {
        let yr = a.exit_date.year();
        let mi = (a.exit_date.month0()) as usize;
        by_net.entry(yr).or_insert([0.0; 12])[mi] += gn(a);
        by_pct.entry(yr).or_insert([0.0; 12])[mi] += gp(a);
        let dd = gpctdd(a);
        by_dd.entry(yr).and_modify(|m| *m = m.min(dd)).or_insert(dd);
    }
    // Column widths for the 17-col month table.
    for ci in 0..17u16 {
        let w = match ci {
            0 => 8.0,
            1..=12 => 9.0,
            13 => 10.0,
            14 => 18.0,
            _ => 10.0,
        };
        ws.set_column_width(ci, w)?;
    }

    section(ws, r, "MONTHLY RETURNS (Net P&L)")?;
    r += 1;
    r = month_block(ws, r, &months, &by_net, &by_dd, false)?;
    r += 1;
    section(ws, r, "MONTHLY RETURNS (% Net P&L)")?;
    r += 1;
    r = month_block(ws, r, &months, &by_pct, &by_dd, true)?;
    r += 1;
    // Restore summary column widths (A–E) after the wide month table.
    for (c, w) in [(0u16, 30.0), (1, 20.0), (2, 12.0), (3, 30.0), (4, 20.0)] {
        ws.set_column_width(c, w)?;
    }
    Ok(r)
}

fn month_block(
    ws: &mut Worksheet,
    mut r: u32,
    months: &[&str; 12],
    data: &std::collections::BTreeMap<i32, [f64; 12]>,
    by_dd: &std::collections::BTreeMap<i32, f64>,
    is_pct: bool,
) -> Result<u32> {
    // Header
    let hf = hdr_fmt();
    let headers: Vec<String> = std::iter::once("Year".to_string())
        .chain(months.iter().map(|m| m.to_string()))
        .chain(["Total", "Max DD", "DD Days", "R/MDD"].iter().map(|s| s.to_string()))
        .collect();
    ws.set_row_height(r, 20.0)?;
    for (ci, h) in headers.iter().enumerate() {
        ws.write_string_with_format(r, ci as u16, h, &hf)?;
    }
    r += 1;
    for (yi, (yr, mos)) in data.iter().enumerate() {
        let total: f64 = mos.iter().sum();
        let max_dd = by_dd.get(yr).copied();
        let r_mdd = match max_dd {
            Some(d) if d != 0.0 && total != 0.0 => total.abs() / d.abs(),
            _ => f64::NAN,
        };
        ws.set_row_height(r, 18.0)?;
        // Year cell
        let yf = Format::new()
            .set_bold()
            .set_font_size(10)
            .set_font_name(FONT)
            .set_font_color(SUBHDR_TX)
            .set_background_color(SUBHDR_BG)
            .set_align(FormatAlign::Center)
            .set_border(FormatBorder::Thin)
            .set_border_color(BORDER);
        ws.write_string_with_format(r, 0, yr.to_string(), &yf)?;
        // Month + total cells
        for ci in 1..=13u16 {
            let v = if ci <= 12 { mos[(ci - 1) as usize] } else { total };
            let plain = Format::new()
                .set_font_size(10)
                .set_font_name(FONT)
                .set_background_color(if yi % 2 == 0 { WHITE } else { ALT_ROW })
                .set_align(FormatAlign::Center)
                .set_border(FormatBorder::Thin)
                .set_border_color(BORDER);
            if v != 0.0 {
                let mut f = Format::new()
                    .set_bold()
                    .set_font_size(10)
                    .set_font_name(FONT)
                    .set_font_color(gv(v))
                    .set_background_color(if v >= 0.0 { GREEN_BG } else { RED_BG })
                    .set_align(FormatAlign::Center)
                    .set_border(FormatBorder::Thin)
                    .set_border_color(BORDER);
                if is_pct {
                    f = f.set_num_format("0.00%");
                    ws.write_number_with_format(r, ci, v / 100.0, &f)?;
                } else {
                    f = f.set_num_format("#,##0.00");
                    ws.write_number_with_format(r, ci, v, &f)?;
                }
            } else {
                ws.write_string_with_format(r, ci, "", &plain)?;
            }
        }
        // Max DD / DD Days / R/MDD
        let plain = Format::new()
            .set_font_size(10)
            .set_font_name(FONT)
            .set_background_color(if yi % 2 == 0 { WHITE } else { ALT_ROW })
            .set_align(FormatAlign::Center)
            .set_border(FormatBorder::Thin)
            .set_border_color(BORDER);
        match max_dd {
            Some(d) => ws.write_number_with_format(r, 14, (d * 100.0).round() / 100.0, &plain.clone().set_num_format("#,##0.00"))?,
            None => ws.write_string_with_format(r, 14, "", &plain)?,
        };
        ws.write_string_with_format(r, 15, "", &plain)?;
        if r_mdd.is_finite() {
            ws.write_number_with_format(r, 16, r_mdd, &plain.clone().set_num_format("#,##0.00"))?;
        } else {
            ws.write_string_with_format(r, 16, "", &plain)?;
        }
        r += 1;
    }
    Ok(r)
}

// ── Sheet 3: Patch wise ──────────────────────────────────────────────────────

struct ChainRow {
    drive: f64,
    cumm: f64,
    peak: f64,
    dd: Option<f64>,
    pct_dd: f64,
    mae: f64,
    lowest_nav: f64,
    live_dd: f64,
    entry: NaiveDate,
    exit: NaiveDate,
    close: f64,
}

struct Chain {
    rows: Vec<ChainRow>,
    entry: Option<NaiveDate>,
    exit: Option<NaiveDate>,
    cagr: Option<f64>,
    pnl_sum: f64,
    live_dd_min: Option<f64>,
}

fn build_chain(patch: &[&Agg], drive: impl Fn(&Agg) -> f64, mae: impl Fn(&Agg) -> f64) -> Chain {
    let (mut prev_cum, mut peak, mut prev_peak) = (100.0_f64, 100.0_f64, 100.0_f64);
    let mut rows = Vec::new();
    let mut pnl_sum = 0.0;
    let mut live_dd_min = f64::INFINITY;
    for a in patch {
        let d = {
            let v = drive(a);
            if v.is_finite() {
                v
            } else {
                0.0
            }
        };
        let cumm = prev_cum * (1.0 + d / 100.0);
        peak = peak.max(cumm);
        let dd = if peak > cumm { Some(cumm - peak) } else { None };
        let pct_dd = match dd {
            Some(x) if peak != 0.0 => x / peak,
            _ => 0.0,
        };
        let m = {
            let v = mae(a);
            if v.is_finite() {
                v
            } else {
                0.0
            }
        };
        let lowest_nav = prev_cum * (1.0 + m / 100.0);
        let live_dd = if prev_peak != 0.0 { (lowest_nav / prev_peak - 1.0) * 100.0 } else { 0.0 };
        rows.push(ChainRow {
            drive: d,
            cumm,
            peak,
            dd,
            pct_dd,
            mae: m,
            lowest_nav,
            live_dd,
            entry: a.entry_date,
            exit: a.exit_date,
            close: a.mid_entry_spot,
        });
        pnl_sum += d;
        live_dd_min = live_dd_min.min(live_dd);
        prev_cum = cumm;
        prev_peak = peak;
    }
    if rows.is_empty() {
        return Chain { rows, entry: None, exit: None, cagr: None, pnl_sum: 0.0, live_dd_min: None };
    }
    let f = patch.first().unwrap();
    let l = patch.last().unwrap();
    let days = (l.exit_date - f.entry_date).num_days() as f64;
    let last_cum = rows.last().unwrap().cumm;
    // CAGR basis matches the Summary sheet: grow from the patch's FIRST-trade NAV
    // (not the reset-to-100 base) to the last, over a 365-day year.
    let first_cum = rows.first().unwrap().cumm;
    let cagr = if days > 0.0 && first_cum > 0.0 && last_cum > 0.0 {
        Some(((last_cum / first_cum).powf(365.0 / days) - 1.0) * 100.0)
    } else {
        None
    };
    Chain {
        entry: Some(f.entry_date),
        exit: Some(l.exit_date),
        cagr,
        pnl_sum,
        live_dd_min: if live_dd_min.is_finite() { Some(live_dd_min) } else { None },
        rows,
    }
}

fn write_patch_wise_sheet(wb: &mut Workbook, aggs: &[Agg], has_ce: bool, has_pe: bool, segments: &[(NaiveDate, NaiveDate)]) -> Result<()> {
    let ws = wb.add_worksheet();
    ws.set_name("Patch wise")?;
    ws.set_freeze_panes(4, 0)?;

    // Patches from the uploaded filter's segment START dates (mirrors EOD
    // excel_builder.py:717-742): a new patch begins (equity resets to 100) when a
    // trade's entry reaches the next segment start. Each trade is assigned the
    // index of the LAST start <= its entry; boundary is the NEXT start (not the
    // segment end), so a spot-adj cascade that re-enters past a window's end stays
    // in that patch. Falls back to a 30-day gap split only when no segments exist
    // (so contiguous patches — end = next start — no longer collapse into one).
    let mut seg_starts: Vec<NaiveDate> = segments.iter().map(|(s, _)| *s).collect();
    seg_starts.sort();
    let mut patches: Vec<Vec<&Agg>> = Vec::new();
    if !seg_starts.is_empty() {
        let mut cur_idx: i64 = -2;
        for a in aggs {
            let mut i: i64 = 0;
            for (j, sm) in seg_starts.iter().enumerate() {
                if *sm <= a.entry_date {
                    i = j as i64;
                } else {
                    break;
                }
            }
            if i != cur_idx {
                patches.push(Vec::new());
                cur_idx = i;
            }
            patches.last_mut().unwrap().push(a);
        }
    } else {
        // Fallback: split on a 30-day gap between prev exit and next entry.
        const GAP: i64 = 30;
        let mut last_exit: Option<NaiveDate> = None;
        for a in aggs {
            let gap = last_exit.map(|le| (a.entry_date - le).num_days()).unwrap_or(0);
            if patches.is_empty() || gap > GAP {
                patches.push(Vec::new());
            }
            patches.last_mut().unwrap().push(a);
            last_exit = Some(a.exit_date);
        }
    }
    if patches.is_empty() {
        return Ok(());
    }

    let opt = if has_ce && has_pe {
        "CE+PE"
    } else if has_ce {
        "CE"
    } else if has_pe {
        "PE"
    } else {
        "Options"
    };
    let nifty_title = format!("Nifty {opt}");

    struct Phase {
        title: String,
        dates: bool,
        midcap: bool,
        detail_hdr: Vec<&'static str>,
        side_hdr: Vec<&'static str>,
        drive: fn(&Agg) -> f64,
        mae: fn(&Agg) -> f64,
    }
    let phases = vec![
        Phase {
            title: "Midcap Future".into(),
            dates: true,
            midcap: true,
            detail_hdr: vec!["Entry Date", "Exit Date", "Midcap Hypo P&L %", "cumm", "Peak", "Close", "Hypo MAE", "Lowest NAV", "Live DD"],
            side_hdr: vec!["Entry", "Exit", "CAGR", "Future P&L %", "Live DD"],
            drive: |a| a.mid_hypo_pnl_pct,
            mae: |a| a.mid_mae,
        },
        Phase {
            title: nifty_title.clone(),
            dates: false,
            midcap: false,
            detail_hdr: vec!["Net P&L %", "Cumulative", "Peak", "DD", "%DD", "MAE", "Lowest NAV", "Actual Live DD"],
            side_hdr: vec!["Entry", "Exit", "CAGR", "Net P&L %", "Live DD"],
            drive: |a| {
                if a.nifty_entry_spot != 0.0 {
                    a.ce_pnl / a.nifty_entry_spot * 100.0
                } else {
                    0.0
                }
            },
            mae: |a| a.ce_leg_mae,
        },
        Phase {
            title: format!("{nifty_title} + Midcap Future"),
            dates: false,
            midcap: false,
            detail_hdr: vec!["Net P&L %", "Cumulative", "Peak", "DD", "%DD", "MAE", "Lowest NAV", "Actual Live DD"],
            side_hdr: vec!["Entry", "Exit", "CAGR", "Net P&L %", "Live DD"],
            drive: |a| a.comb_net_pct,
            mae: |a| a.comb_final_mae,
        },
    ];

    let pct_fmt = "0.00\"%\"";
    let mut col: u16 = 0;
    for ph in &phases {
        let chains: Vec<Chain> = patches.iter().map(|p| build_chain(p, ph.drive, ph.mae)).collect();
        let dw = ph.detail_hdr.len() as u16;
        let detail_start = col;
        let side_start = col + dw + 1;

        // Row 0 — block title (navy).
        let tf = Format::new()
            .set_bold()
            .set_font_size(11)
            .set_font_name(FONT)
            .set_font_color(WHITE)
            .set_background_color(NAVY)
            .set_align(FormatAlign::Left);
        ws.merge_range(0, detail_start, 0, detail_start + dw - 1, &ph.title, &tf)?;
        // Row 1 — subtitle.
        let sf = Format::new()
            .set_bold()
            .set_font_size(9)
            .set_font_name(FONT)
            .set_font_color(SUBHDR_TX)
            .set_background_color(SUBHDR_BG)
            .set_align(FormatAlign::Left);
        ws.merge_range(1, detail_start, 1, detail_start + dw - 1, "Phase wise Distribution", &sf)?;
        // Row 3 — headers.
        for (i, h) in ph.detail_hdr.iter().enumerate() {
            ws.write_string_with_format(3, detail_start + i as u16, *h, &hdr_fmt())?;
        }
        let side_fmt = hdr_fmt().set_background_color(SECTION);
        for (i, h) in ph.side_hdr.iter().enumerate() {
            ws.write_string_with_format(3, side_start + i as u16, *h, &side_fmt)?;
        }

        // Detail rows (row 4+).
        let mut rr: u32 = 4;
        for ch in &chains {
            for rw in &ch.rows {
                let mut c2 = detail_start;
                if ph.dates {
                    pval_date(ws, rr, c2, rw.entry)?;
                    c2 += 1;
                    pval_date(ws, rr, c2, rw.exit)?;
                    c2 += 1;
                }
                if ph.midcap {
                    pval(ws, rr, c2, rw.drive, None)?;
                    c2 += 1;
                    pval(ws, rr, c2, rw.cumm, None)?;
                    c2 += 1;
                    pval(ws, rr, c2, rw.peak, None)?;
                    c2 += 1;
                    pval(ws, rr, c2, rw.close, None)?;
                    c2 += 1;
                    pval(ws, rr, c2, rw.mae, Some(pct_fmt))?;
                    c2 += 1;
                    pval(ws, rr, c2, rw.lowest_nav, None)?;
                    c2 += 1;
                    pval(ws, rr, c2, rw.live_dd, Some(pct_fmt))?;
                } else {
                    pval(ws, rr, c2, rw.drive, None)?;
                    c2 += 1;
                    pval(ws, rr, c2, rw.cumm, None)?;
                    c2 += 1;
                    pval(ws, rr, c2, rw.peak, None)?;
                    c2 += 1;
                    match rw.dd {
                        Some(d) => pval(ws, rr, c2, d, None)?,
                        None => pblank(ws, rr, c2)?,
                    }
                    c2 += 1;
                    pval(ws, rr, c2, rw.pct_dd, None)?;
                    c2 += 1;
                    pval(ws, rr, c2, rw.mae, None)?;
                    c2 += 1;
                    pval(ws, rr, c2, rw.lowest_nav, None)?;
                    c2 += 1;
                    pval(ws, rr, c2, rw.live_dd, None)?;
                }
                rr += 1;
            }
        }

        // Side table rows (one per patch).
        for (i, ch) in chains.iter().enumerate() {
            let sr = 4 + i as u32;
            let mut c3 = side_start;
            match ch.entry {
                Some(d) => pval_date(ws, sr, c3, d)?,
                None => pblank(ws, sr, c3)?,
            }
            c3 += 1;
            match ch.exit {
                Some(d) => pval_date(ws, sr, c3, d)?,
                None => pblank(ws, sr, c3)?,
            }
            c3 += 1;
            match ch.cagr {
                Some(v) => pval(ws, sr, c3, v, Some(pct_fmt))?,
                None => pblank(ws, sr, c3)?,
            }
            c3 += 1;
            pval(ws, sr, c3, ch.pnl_sum, None)?;
            c3 += 1;
            match ch.live_dd_min {
                Some(v) => pval(ws, sr, c3, v, None)?,
                None => pblank(ws, sr, c3)?,
            }
        }

        for i in 0..dw {
            ws.set_column_width(detail_start + i, 12.0)?;
        }
        for i in 0..ph.side_hdr.len() as u16 {
            ws.set_column_width(side_start + i, 12.0)?;
        }
        col = side_start + ph.side_hdr.len() as u16 + 1;
    }
    Ok(())
}

fn pcell() -> Format {
    Format::new()
        .set_font_size(10)
        .set_font_name(FONT)
        .set_align(FormatAlign::Center)
        .set_border(FormatBorder::Thin)
        .set_border_color(BORDER)
}

fn pval(ws: &mut Worksheet, r: u32, c: u16, v: f64, fmt: Option<&str>) -> Result<()> {
    // Display-only 2-decimal default ("0.00"); an explicit fmt (e.g. the "%" cells)
    // overrides it. The full-precision f64 is still stored, so clicking a cell or
    // referencing it in a formula sees the exact value — only the rendering rounds.
    let f = pcell().set_num_format(fmt.unwrap_or("0.00"));
    ws.write_number_with_format(r, c, v, &f)?;
    Ok(())
}

fn pval_date(ws: &mut Worksheet, r: u32, c: u16, d: NaiveDate) -> Result<()> {
    ws.write_datetime_with_format(r, c, to_xdt(d)?, &pcell().set_num_format("dd-mm-yyyy"))?;
    Ok(())
}

fn pblank(ws: &mut Worksheet, r: u32, c: u16) -> Result<()> {
    ws.write_string_with_format(r, c, "", &pcell())?;
    Ok(())
}
