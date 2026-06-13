//! `ireport` — Excel/ZIP output via `rust_xlsxwriter`, written to disk or a
//! buffer (constant memory; OOM-safety Layer 2).
//!
//! Reproduces the EOD workbook shape: a dynamic Trade Sheet (trade-level fields
//! on the first leg row) + a Summary sheet. The patch-wise 4th tab and the
//! Midcap overlay columns are follow-ups.

use anyhow::Result;
use rust_xlsxwriter::{Format, Workbook};

use iengine::analytics::TradeAnalytics;
use iengine::{Analysis, ExitReason, Overlay, TradeLegRow};

const TRADE_HEADERS: &[&str] = &[
    "Trade", "Leg", "Index", "Entry Date", "Entry Time", "Exit Date", "Exit Time", "Expiry",
    "Entry Spot", "Exit Spot", "Type", "Strike", "B/S", "Qty", "Entry Price", "Exit Price",
    "MAE %", "MFE %", "Net P&L", "% P&L", "Cumulative", "Peak", "DD", "% DD", "Lowest NAV",
    "Live DD %", "Exit Reason",
];

fn hhmm(min: u16) -> String {
    format!("{:02}:{:02}", min / 60, min % 60)
}

fn reason_str(r: ExitReason) -> &'static str {
    match r {
        ExitReason::Time => "TIME",
        ExitReason::StopLoss => "SL",
        ExitReason::Target => "TARGET",
        ExitReason::TrailingStop => "TRAIL_SL",
        ExitReason::OverallSl => "OVERALL_SL",
        ExitReason::OverallTarget => "OVERALL_TARGET",
        ExitReason::SpotAdjust => "SPOT_ADJ",
    }
}

/// Gap (days) above which a new patch starts in the patch-wise sheet.
const PATCH_GAP_DAYS: i64 = 7;

/// Build the workbook in memory and return the .xlsx bytes.
pub fn workbook_bytes(symbol: &str, rows: &[TradeLegRow], analysis: &Analysis) -> Result<Vec<u8>> {
    let mut wb = Workbook::new();
    write_trade_sheet(&mut wb, symbol, rows, analysis)?;
    write_summary_sheet(&mut wb, symbol, analysis)?;
    write_patch_sheet(&mut wb, analysis)?;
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
    write_trade_sheet(&mut wb, symbol, rows, analysis)?;
    write_summary_sheet(&mut wb, symbol, analysis)?;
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
    write_trade_sheet(&mut wb, symbol, rows, analysis)?;
    write_summary_sheet(&mut wb, symbol, analysis)?;
    write_patch_sheet(&mut wb, analysis)?;
    write_combined_sheet(&mut wb, overlay)?;
    wb.save(path)?;
    Ok(())
}

/// Combined (Midcap overlay) sheet — Midcap + Combined columns per trade.
fn write_combined_sheet(wb: &mut Workbook, overlay: &Overlay) -> Result<()> {
    let ws = wb.add_worksheet();
    ws.set_name("Combined (Midcap)")?;
    let hdr = Format::new().set_bold();
    let pct = Format::new().set_num_format("0.00");
    let money = Format::new().set_num_format("#,##0.00");
    let cols = [
        "Trade", "Entry", "Exit", "NIFTY % P&L", "Midcap Entry Spot", "Midcap Exit Spot",
        "Midcap No Of Days", "Midcap Rollover %", "Midcap Leg P&L %", "Midcap MAE", "Midcap MFE",
        "Combined Net P&L %", "Combined Final MAE", "Combined Cumulative", "Combined Peak",
        "Combined % DD", "Combined Lowest NAV", "Combined Live DD %",
    ];
    for (c, h) in cols.iter().enumerate() {
        ws.write_string_with_format(0, c as u16, *h, &hdr)?;
    }
    let mut r = 1u32;
    for t in &overlay.trades {
        ws.write_number(r, 0, t.trade_id as f64)?;
        ws.write_string(r, 1, &t.entry_date.to_string())?;
        ws.write_string(r, 2, &t.exit_date.to_string())?;
        ws.write_number_with_format(r, 3, t.nifty_pnl_pct, &pct)?;
        ws.write_number_with_format(r, 4, t.midcap_entry_spot, &money)?;
        ws.write_number_with_format(r, 5, t.midcap_exit_spot, &money)?;
        ws.write_number(r, 6, t.midcap_no_of_days as f64)?;
        ws.write_number_with_format(r, 7, t.midcap_rollover_pct, &pct)?;
        ws.write_number_with_format(r, 8, t.midcap_leg_pnl_pct, &pct)?;
        ws.write_number_with_format(r, 9, t.midcap_mae, &pct)?;
        ws.write_number_with_format(r, 10, t.midcap_mfe, &pct)?;
        ws.write_number_with_format(r, 11, t.combined_net_pct, &pct)?;
        ws.write_number_with_format(r, 12, t.combined_final_mae, &pct)?;
        ws.write_number_with_format(r, 13, t.combined_cumulative, &money)?;
        ws.write_number_with_format(r, 14, t.combined_peak, &money)?;
        ws.write_number_with_format(r, 15, t.combined_dd_pct, &pct)?;
        ws.write_number_with_format(r, 16, t.combined_lowest_nav, &money)?;
        ws.write_number_with_format(r, 17, t.combined_live_dd, &pct)?;
        r += 1;
    }
    Ok(())
}

/// Patch-wise sheet: gap-split patches, each NAV re-based to 100 (first-trade
/// peak = 100), as stacked blocks.
fn write_patch_sheet(wb: &mut Workbook, analysis: &Analysis) -> Result<()> {
    let ws = wb.add_worksheet();
    ws.set_name("Patch-wise")?;
    let hdr = Format::new().set_bold();
    let pct = Format::new().set_num_format("0.00");
    let money = Format::new().set_num_format("#,##0.00");

    let patches = iengine::patches(&analysis.trades, PATCH_GAP_DAYS);
    let mut r = 0u32;
    for p in &patches {
        ws.write_string_with_format(
            r,
            0,
            &format!(
                "Patch {} — {} to {}   return {:.2}%   maxDD {:.2}%",
                p.index, p.start, p.end, p.ret_pct, p.max_dd_pct
            ),
            &hdr,
        )?;
        r += 1;
        for (c, h) in ["Trade", "Entry", "Exit", "P&L %", "Cumulative", "Peak", "% DD", "Live DD %"].iter().enumerate() {
            ws.write_string_with_format(r, c as u16, *h, &hdr)?;
        }
        r += 1;
        for t in &p.trades {
            ws.write_number(r, 0, t.trade_id as f64)?;
            ws.write_string(r, 1, &t.entry_date.to_string())?;
            ws.write_string(r, 2, &t.exit_date.to_string())?;
            ws.write_number_with_format(r, 3, t.pnl_pct, &pct)?;
            ws.write_number_with_format(r, 4, t.cumulative, &money)?;
            ws.write_number_with_format(r, 5, t.peak, &money)?;
            ws.write_number_with_format(r, 6, t.dd_pct, &pct)?;
            ws.write_number_with_format(r, 7, t.live_dd, &pct)?;
            r += 1;
        }
        r += 1; // blank row between patches
    }
    Ok(())
}

fn write_trade_sheet(
    wb: &mut Workbook,
    symbol: &str,
    rows: &[TradeLegRow],
    analysis: &Analysis,
) -> Result<()> {
    let ws = wb.add_worksheet();
    ws.set_name("Trade Sheet")?;

    let hdr = Format::new().set_bold();
    let money = Format::new().set_num_format("#,##0.00");
    let pct = Format::new().set_num_format("0.00");
    let datef = Format::new();

    for (c, h) in TRADE_HEADERS.iter().enumerate() {
        ws.write_string_with_format(0, c as u16, *h, &hdr)?;
    }

    // Trade-level analytics keyed by trade id.
    use std::collections::HashMap;
    let agg: HashMap<u32, &TradeAnalytics> =
        analysis.trades.iter().map(|t| (t.trade_id, t)).collect();

    // Canonical order: entry date, trade, leg.
    let mut order: Vec<&TradeLegRow> = rows.iter().collect();
    order.sort_by(|a, b| {
        a.entry_date
            .cmp(&b.entry_date)
            .then(a.trade_id.cmp(&b.trade_id))
            .then(a.leg_id.cmp(&b.leg_id))
    });

    let mut last_trade: Option<u32> = None;
    let mut r: u32 = 1;
    for row in order {
        let first_leg = last_trade != Some(row.trade_id);
        last_trade = Some(row.trade_id);

        let mut c = 0u16;
        let num = |ws: &mut rust_xlsxwriter::Worksheet, col: &mut u16, v: f64, f: &Format| -> Result<()> {
            ws.write_number_with_format(r, *col, v, f)?;
            *col += 1;
            Ok(())
        };
        ws.write_number(r, c, row.trade_id as f64)?; c += 1;
        ws.write_number(r, c, row.leg_id as f64)?; c += 1;
        ws.write_string(r, c, symbol)?; c += 1;
        ws.write_string_with_format(r, c, &row.entry_date.to_string(), &datef)?; c += 1;
        ws.write_string(r, c, &hhmm(row.entry_minute))?; c += 1;
        ws.write_string_with_format(r, c, &row.exit_date.to_string(), &datef)?; c += 1;
        ws.write_string(r, c, &hhmm(row.exit_minute))?; c += 1;
        ws.write_string_with_format(r, c, &row.expiry.to_string(), &datef)?; c += 1;
        num(ws, &mut c, row.entry_spot_x100 as f64 / 100.0, &money)?;
        num(ws, &mut c, row.exit_spot_x100 as f64 / 100.0, &money)?;
        ws.write_string(r, c, match row.opt { idata::OptType::Ce => "CE", idata::OptType::Pe => "PE" })?; c += 1;
        num(ws, &mut c, row.strike_x100 as f64 / 100.0, &money)?;
        ws.write_string(r, c, match row.side { idata::PosSide::Buy => "B", idata::PosSide::Sell => "S" })?; c += 1;
        ws.write_number(r, c, row.qty as f64)?; c += 1;
        num(ws, &mut c, row.entry_x100 as f64 / 100.0, &money)?;
        num(ws, &mut c, row.exit_x100 as f64 / 100.0, &money)?;
        num(ws, &mut c, row.mae_pct, &pct)?;
        num(ws, &mut c, row.mfe_pct, &pct)?;

        // Trade-level fields on the first leg only.
        if first_leg {
            if let Some(t) = agg.get(&row.trade_id) {
                num(ws, &mut c, t.net_pnl_rupees, &money)?;
                num(ws, &mut c, t.pnl_pct, &pct)?;
                num(ws, &mut c, t.cumulative, &money)?;
                num(ws, &mut c, t.peak, &money)?;
                num(ws, &mut c, t.dd, &money)?;
                num(ws, &mut c, t.dd_pct, &pct)?;
                num(ws, &mut c, t.lowest_nav, &money)?;
                num(ws, &mut c, t.live_dd, &pct)?;
            } else {
                c += 8;
            }
        } else {
            c += 8;
        }
        ws.write_string(r, c, reason_str(row.exit_reason))?;
        r += 1;
    }
    ws.set_freeze_panes(1, 0)?;
    Ok(())
}

fn write_summary_sheet(wb: &mut Workbook, symbol: &str, analysis: &Analysis) -> Result<()> {
    let ws = wb.add_worksheet();
    ws.set_name("Summary")?;
    let title = Format::new().set_bold();
    let s = &analysis.summary;

    ws.write_string_with_format(0, 0, &format!("{symbol} — Backtest Summary"), &title)?;
    let mut r = 2u32;
    let mut kv = |ws: &mut rust_xlsxwriter::Worksheet, label: &str, val: f64| -> Result<()> {
        ws.write_string(r, 0, label)?;
        ws.write_number(r, 1, val)?;
        r += 1;
        Ok(())
    };
    kv(ws, "Trades", s.num_trades as f64)?;
    kv(ws, "Total P&L (₹)", s.total_pnl_rupees)?;
    kv(ws, "Total P&L (% NAV)", s.total_pnl_pct)?;
    kv(ws, "Win %", s.win_pct)?;
    kv(ws, "Loss %", s.loss_pct)?;
    kv(ws, "Avg Win %", s.avg_win_pct)?;
    kv(ws, "Avg Loss %", s.avg_loss_pct)?;
    kv(ws, "Max Drawdown %", s.max_dd_pct)?;
    kv(ws, "CAGR %", s.cagr)?;
    kv(ws, "CAR / MDD", s.car_mdd)?;
    kv(ws, "Live DD Max %", s.live_dd_max)?;
    kv(ws, "Live DD Avg %", s.live_dd_avg)?;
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
