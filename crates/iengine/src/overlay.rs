//! NIFTY + Midcap combined overlay — port of the EOD `compute_midcap_legs` +
//! excel_builder combined-column logic, on 1-minute Midcap index data.
//!
//! Per NIFTY trade, overlay a Midcap index hypothetical (entry/exit spot, signed
//! leg P&L with optional monthly rollover cost, carry-adjusted MAE/MFE), then
//! combine: Combined Net P&L%, Net-MAE cross-pairing
//! `min(M-MFE+N-MAE, M-MAE+N-MFE, combined%)`, and a combined NAV chain with the
//! previous-peak Live-DD rule (first trade peak = 100).

use std::collections::HashMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use idata::types::{PosSide, BARS_PER_DAY, SESSION_START_MIN};
use idata::DataStore;

use crate::analytics::Analysis;
use crate::engine::TradeLegRow;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MidcapMode {
    /// Pure index spot move.
    Spot,
    /// Index move plus a monthly rollover cost (synthetic-future style).
    Hypothetical,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct MidcapLeg {
    pub mode: MidcapMode,
    pub position: PosSide,
    #[serde(default)]
    pub cost_pct_per_month: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MidcapConfig {
    /// Midcap index symbol in the store (its spot = the index level).
    pub symbol: String,
    pub legs: Vec<MidcapLeg>,
}

/// Combined per-trade row.
#[derive(Debug, Clone)]
pub struct CombinedTrade {
    pub trade_id: u32,
    pub entry_date: NaiveDate,
    pub exit_date: NaiveDate,
    pub nifty_pnl_pct: f64,
    pub midcap_entry_spot: f64,
    pub midcap_exit_spot: f64,
    pub midcap_no_of_days: i64,
    pub midcap_leg_pnl_pct: f64,
    pub midcap_rollover_pct: f64,
    pub midcap_mae: f64,
    pub midcap_mfe: f64,
    pub combined_net_pct: f64,
    pub combined_final_mae: f64,
    pub combined_cumulative: f64,
    pub combined_peak: f64,
    pub combined_dd_pct: f64,
    pub combined_lowest_nav: f64,
    pub combined_live_dd: f64,
}

#[derive(Debug, Clone, Default)]
pub struct OverlaySummary {
    pub combined_total_pct: f64,
    pub combined_max_dd_pct: f64,
    pub combined_live_dd_max: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Overlay {
    pub trades: Vec<CombinedTrade>,
    pub summary: OverlaySummary,
}

/// Compute the combined overlay. `midcap` is a DataStore whose spot is the
/// Midcap index (e.g. opened on "MIDCPNIFTY"). Returns combined per-trade rows.
pub fn compute_overlay(
    nifty: &Analysis,
    rows: &[TradeLegRow],
    midcap: &DataStore,
    cfg: &MidcapConfig,
) -> Overlay {
    // Per-trade NIFTY aggregates from the leg rows.
    let mut nmae: HashMap<u32, f64> = HashMap::new();
    let mut nmfe: HashMap<u32, f64> = HashMap::new();
    let mut entry_bar: HashMap<u32, u16> = HashMap::new();
    let mut exit_bar: HashMap<u32, u16> = HashMap::new();
    for r in rows {
        *nmae.entry(r.trade_id).or_default() += r.mae_pct;
        *nmfe.entry(r.trade_id).or_default() += r.mfe_pct;
        // first leg sets the bars
        entry_bar
            .entry(r.trade_id)
            .or_insert(r.entry_minute.saturating_sub(SESSION_START_MIN));
        exit_bar
            .entry(r.trade_id)
            .or_insert(r.exit_minute.saturating_sub(SESSION_START_MIN));
    }

    let mut out = Vec::with_capacity(nifty.trades.len());
    let mut nav = 100.0f64;
    let mut peak = 100.0f64;

    for t in &nifty.trades {
        let eb = *entry_bar.get(&t.trade_id).unwrap_or(&0);
        let xb = *exit_bar.get(&t.trade_id).unwrap_or(&(BARS_PER_DAY - 1));
        let n_mae = *nmae.get(&t.trade_id).unwrap_or(&0.0);
        let n_mfe = *nmfe.get(&t.trade_id).unwrap_or(&0.0);

        let entry_spot = midcap
            .day(t.entry_date)
            .and_then(|s| s.spot_bar(eb))
            .map(|s| s[3] as f64 / 100.0);
        let exit_spot = midcap
            .day(t.exit_date)
            .and_then(|s| s.spot_bar(xb))
            .map(|s| s[3] as f64 / 100.0);

        let (entry_spot, exit_spot) = match (entry_spot, exit_spot) {
            (Some(e), Some(x)) if e != 0.0 => (e, x),
            _ => {
                // No Midcap data → overlay degenerates to the NIFTY trade.
                push_combined(&mut out, t, 0.0, 0.0, 0, 0.0, 0.0, 0.0, 0.0, n_mae, n_mfe, &mut nav, &mut peak);
                continue;
            }
        };

        let no_of_days = (t.exit_date - t.entry_date).num_days();
        let raw = exit_spot - entry_spot;

        let (mut leg_pnl_pct_frac, mut roll_repr, mut tot_mae, mut tot_mfe) = (0.0, 0.0, 0.0, 0.0);
        for leg in &cfg.legs {
            let csign = if leg.position == PosSide::Sell { 1.0 } else { -1.0 };
            let sp = if leg.position == PosSide::Sell { -raw } else { raw };
            let sp_pct = sp / entry_spot;
            let cost = if leg.mode == MidcapMode::Hypothetical { leg.cost_pct_per_month } else { 0.0 };
            let roll = cost / 100.0 * (no_of_days as f64) / 30.0;
            let (pnl_pct, rr) = match leg.mode {
                MidcapMode::Spot => (sp_pct, 0.0),
                MidcapMode::Hypothetical => (sp_pct + csign * roll, csign * roll * 100.0),
            };
            leg_pnl_pct_frac += pnl_pct;
            roll_repr += rr;

            // Carry-adjusted MAE/MFE over (entry_bar, exit] minutes.
            let f_entry = entry_spot * (1.0 + csign * roll);
            let (mut max_fh, mut min_fl) = (f64::MIN, f64::MAX);
            let days = midcap.trading().days();
            if let (Ok(i0), Ok(i1)) =
                (days.binary_search(&t.entry_date), days.binary_search(&t.exit_date))
            {
                for (di, day) in days.iter().enumerate().take(i1 + 1).skip(i0) {
                    let snap = match midcap.day(*day) {
                        Some(s) => s,
                        None => continue,
                    };
                    let start = if di == i0 { eb + 1 } else { 0 };
                    let end = if di == i1 { xb } else { BARS_PER_DAY - 1 };
                    let cr = csign * cost / 100.0 * ((t.exit_date - *day).num_days() as f64) / 30.0;
                    for bar in start..=end {
                        if let Some(s) = snap.spot_bar(bar) {
                            let h = s[1] as f64 / 100.0 * (1.0 + cr);
                            let l = s[2] as f64 / 100.0 * (1.0 + cr);
                            max_fh = max_fh.max(h);
                            min_fl = min_fl.min(l);
                        }
                    }
                }
            }
            if max_fh == f64::MIN {
                max_fh = f_entry;
                min_fl = f_entry;
            }
            let (mae, mfe) = if leg.position == PosSide::Buy {
                ((min_fl / f_entry - 1.0) * 100.0, (max_fh / f_entry - 1.0) * 100.0)
            } else {
                ((1.0 - max_fh / f_entry) * 100.0, (1.0 - min_fl / f_entry) * 100.0)
            };
            tot_mae += mae;
            tot_mfe += mfe;
        }

        push_combined(
            &mut out, t, entry_spot, exit_spot, no_of_days, leg_pnl_pct_frac, roll_repr, tot_mae,
            tot_mfe, n_mae, n_mfe, &mut nav, &mut peak,
        );
    }

    let summary = OverlaySummary {
        combined_total_pct: out.iter().map(|c| c.combined_net_pct).sum(),
        combined_max_dd_pct: out.iter().map(|c| c.combined_dd_pct).fold(0.0, f64::min),
        combined_live_dd_max: out.iter().map(|c| c.combined_live_dd).fold(0.0, f64::min),
    };
    Overlay { trades: out, summary }
}

#[allow(clippy::too_many_arguments)]
fn push_combined(
    out: &mut Vec<CombinedTrade>,
    t: &crate::analytics::TradeAnalytics,
    entry_spot: f64,
    exit_spot: f64,
    no_of_days: i64,
    leg_pnl_pct_frac: f64,
    roll_repr: f64,
    tot_mae: f64,
    tot_mfe: f64,
    n_mae: f64,
    n_mfe: f64,
    nav: &mut f64,
    peak: &mut f64,
) {
    let combined_net_pct = t.pnl_pct + leg_pnl_pct_frac * 100.0;
    let nm1 = tot_mfe + n_mae;
    let nm2 = tot_mae + n_mfe;
    let final_mae = nm1.min(nm2).min(combined_net_pct);

    let prev_nav = *nav;
    let prev_peak = *peak;
    *nav = prev_nav * (1.0 + combined_net_pct / 100.0);
    *peak = prev_peak.max(*nav);
    let dd_pct = if *peak != 0.0 { (*nav / *peak - 1.0) * 100.0 } else { 0.0 };
    let lowest_nav = prev_nav * (1.0 + final_mae / 100.0);
    let live_dd = if prev_peak != 0.0 { (lowest_nav / prev_peak - 1.0) * 100.0 } else { 0.0 };

    out.push(CombinedTrade {
        trade_id: t.trade_id,
        entry_date: t.entry_date,
        exit_date: t.exit_date,
        nifty_pnl_pct: t.pnl_pct,
        midcap_entry_spot: entry_spot,
        midcap_exit_spot: exit_spot,
        midcap_no_of_days: no_of_days,
        midcap_leg_pnl_pct: leg_pnl_pct_frac * 100.0,
        midcap_rollover_pct: roll_repr,
        midcap_mae: tot_mae,
        midcap_mfe: tot_mfe,
        combined_net_pct,
        combined_final_mae: final_mae,
        combined_cumulative: *nav,
        combined_peak: *peak,
        combined_dd_pct: dd_pct,
        combined_lowest_nav: lowest_nav,
        combined_live_dd: live_dd,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::analyze;
    use crate::engine::ExitReason;
    use idata::dates::to_days;
    use idata::snapshot::DaySnapshotBuilder;
    use idata::types::{OptType, SESSION_START_MIN as SS};
    use std::path::PathBuf;

    fn leg_row(tid: u32, net_x100: i64, spot_x100: i64, mae: f64, mfe: f64, day: NaiveDate, eb: u16, xb: u16) -> TradeLegRow {
        TradeLegRow {
            trade_id: tid, leg_id: 1, entry_date: day, exit_date: day, expiry: day,
            opt: OptType::Ce, side: PosSide::Sell, strike_x100: 0, qty: 75,
            entry_minute: SS + eb, exit_minute: SS + xb, entry_spot_x100: spot_x100, exit_spot_x100: spot_x100,
            raw_entry_x100: 0, raw_exit_x100: 0, entry_x100: 0, exit_x100: 0,
            net_pnl_x100: net_x100, mae_pct: mae, mfe_pct: mfe, exit_reason: ExitReason::Time, roll_count: 0,
        }
    }

    #[test]
    fn overlay_spot_leg() {
        let root = std::env::temp_dir().join(format!("overlay_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let snap = root.join("MIDCPNIFTY/snapshots");
        std::fs::create_dir_all(&snap).unwrap();
        let day = NaiveDate::from_ymd_opt(2025, 1, 29).unwrap();
        // Midcap index spot: entry bar5 = 10000.00, exit bar360 = 10100.00 (+1%).
        let mut b = DaySnapshotBuilder::new("MIDCPNIFTY", to_days(day), BARS_PER_DAY, SS);
        b.set_spot(5, 1_000_000, 1_000_000, 1_000_000, 1_000_000);
        b.set_spot(360, 1_010_000, 1_010_000, 1_009_000, 1_010_000);
        b.write(&snap.join("2025-01-29.its2")).unwrap();
        std::fs::write(root.join("MIDCPNIFTY/expiries.json"), b"{}").unwrap();
        let store = DataStore::open(&root, "MIDCPNIFTY").unwrap();

        // One NIFTY trade: spot 23000 (=2_300_000), net +230 pts → +1% pnl.
        let rows = vec![leg_row(1, 23000, 2_300_000, -0.5, 0.5, day, 5, 360)];
        let a = analyze(&rows);
        let cfg = MidcapConfig {
            symbol: "MIDCPNIFTY".into(),
            legs: vec![MidcapLeg { mode: MidcapMode::Spot, position: PosSide::Sell, cost_pct_per_month: 0.0 }],
        };
        let ov = compute_overlay(&a, &rows, &store, &cfg);
        assert_eq!(ov.trades.len(), 1);
        let c = &ov.trades[0];
        assert!((c.midcap_entry_spot - 10000.0).abs() < 1e-6);
        assert!((c.midcap_exit_spot - 10100.0).abs() < 1e-6);
        // SELL midcap, index rose 1% → midcap leg pnl% = -1%.
        assert!((c.midcap_leg_pnl_pct - (-1.0)).abs() < 1e-6);
        // combined = nifty +1% + midcap -1% = ~0%.
        assert!(c.combined_net_pct.abs() < 1e-6);
        // EOD Midcap MAE/MFE: entry-day bar EXCLUDED (scan bar6..360), ÷ f_entry
        // (=10000, cost 0). Only bar360 has data: high 10100, low 10090.
        // SELL: MAE=(1-10100/10000)*100=-1.0, MFE=(1-10090/10000)*100=-0.9.
        assert!((c.midcap_mae - (-1.0)).abs() < 1e-6, "midcap_mae={}", c.midcap_mae);
        assert!((c.midcap_mfe - (-0.9)).abs() < 1e-6, "midcap_mfe={}", c.midcap_mfe);
        let _ = std::fs::remove_dir_all(&root);
    }
}
