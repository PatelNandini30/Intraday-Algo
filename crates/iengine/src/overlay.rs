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
use crate::strategy::{SpotAdjust, SpotDir, StopBasis};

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
    /// Independent spot adjustment evaluated on the *Midcap* index: when the
    /// Midcap spot moves by the configured amount from entry, the Midcap leg
    /// exits early at that bar (the NIFTY side is untouched). `None` = hold to
    /// the NIFTY trade's scheduled exit.
    #[serde(default)]
    pub spot_adjust: Option<SpotAdjust>,
}

/// First bar (from `entry_bar`+1 through `exit_bar`) at which the Midcap index
/// spot breaches the rise/fall threshold. Mirrors `engine::compute_spot_cap` but
/// runs on the Midcap store. `None` = never breached within the window.
fn midcap_spot_cap(
    store: &DataStore,
    entry_spot_x100: i64,
    entry_day: NaiveDate,
    entry_bar: u16,
    exit_day: NaiveDate,
    exit_bar: u16,
    adj: &SpotAdjust,
) -> Option<(NaiveDate, u16)> {
    let amt = match adj.basis {
        StopBasis::Pct | StopBasis::UnderlyingPct => entry_spot_x100 as f64 * adj.value / 100.0,
        StopBasis::Points | StopBasis::UnderlyingPts => adj.value * 100.0,
    };
    let rise = entry_spot_x100 as f64 + amt;
    let fall = entry_spot_x100 as f64 - amt;
    let days = store.trading().days();
    let i0 = days.binary_search(&entry_day).ok()?;
    let i1 = days.binary_search(&exit_day).ok()?;
    for (di, day) in days.iter().enumerate().take(i1 + 1).skip(i0) {
        let snap = match store.day(*day) {
            Some(s) => s,
            None => continue,
        };
        let start = if di == i0 { entry_bar + 1 } else { 0 };
        let end = if di == i1 { exit_bar } else { BARS_PER_DAY - 1 };
        for bar in start..=end {
            if let Some(s) = snap.spot_bar(bar) {
                let c = s[3] as f64;
                let hit = match adj.dir {
                    SpotDir::Rise => c >= rise,
                    SpotDir::Fall => c <= fall,
                    SpotDir::Both => c >= rise || c <= fall,
                };
                if hit {
                    return Some((*day, bar));
                }
            }
        }
    }
    None
}

/// Combined per-trade row.
#[derive(Debug, Clone)]
pub struct CombinedTrade {
    pub trade_id: u32,
    /// Spot-adjustment segment index within the trade (0 = original entry,
    /// 1,2,… = re-entries). Together with `trade_id` this is the NAV-node key
    /// that joins a combined row back to its per-segment trade row.
    pub segment: u32,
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
    /// Midcap index symbol (e.g. "NIFTYMIDCAP100"), for report labels.
    pub midcap_symbol: String,
    /// True if any midcap leg ran in Hypothetical (synthetic-future) mode;
    /// drives the "Hypothetical Future" vs "Spot" label in the summary sheet.
    pub midcap_mode_hypo: bool,
}

/// Compute the combined overlay. `midcap` is a DataStore whose spot is the
/// Midcap index (e.g. opened on "MIDCPNIFTY"). Returns combined per-trade rows.
pub fn compute_overlay(
    nifty: &Analysis,
    rows: &[TradeLegRow],
    midcap: &DataStore,
    cfg: &MidcapConfig,
) -> Overlay {
    // Per-NAV-node NIFTY aggregates from the leg rows. Keyed by
    // (trade_id, segment): a spot-adjustment re-entry shares its trade's
    // trade_id but has its own segment, so it MUST use its own intraday
    // entry/exit bars (not the first segment's). For non-spot-adjust trades
    // there is a single segment (0) per trade, so this is identical to the
    // old trade_id-only keying — parity-safe.
    let mut nmae: HashMap<(u32, u32), f64> = HashMap::new();
    let mut nmfe: HashMap<(u32, u32), f64> = HashMap::new();
    let mut entry_bar: HashMap<(u32, u32), u16> = HashMap::new();
    let mut exit_bar: HashMap<(u32, u32), u16> = HashMap::new();
    for r in rows {
        let node = (r.trade_id, r.segment);
        *nmae.entry(node).or_default() += r.mae_pct;
        *nmfe.entry(node).or_default() += r.mfe_pct;
        // first leg sets the bars
        entry_bar
            .entry(node)
            .or_insert(r.entry_minute.saturating_sub(SESSION_START_MIN));
        exit_bar
            .entry(node)
            .or_insert(r.exit_minute.saturating_sub(SESSION_START_MIN));
    }

    let mut out = Vec::with_capacity(nifty.trades.len());
    let mut nav = 100.0f64;
    let mut peak = 100.0f64;

    for t in &nifty.trades {
        let node = (t.trade_id, t.segment);
        let eb = *entry_bar.get(&node).unwrap_or(&0);
        let xb = *exit_bar.get(&node).unwrap_or(&(BARS_PER_DAY - 1));
        let n_mae = *nmae.get(&node).unwrap_or(&0.0);
        let n_mfe = *nmfe.get(&node).unwrap_or(&0.0);

        let entry_spot_x100 = midcap.day(t.entry_date).and_then(|s| s.spot_bar(eb)).map(|s| s[3] as i64);
        let entry_spot = entry_spot_x100.map(|v| v as f64 / 100.0);

        // Independent Midcap spot adjustment: truncate the Midcap leg early at the
        // first bar the Midcap index breaches the threshold (NIFTY side unchanged).
        let (xd_eff, xb_eff) = match (&cfg.spot_adjust, entry_spot_x100) {
            (Some(adj), Some(e)) if e != 0 => {
                midcap_spot_cap(midcap, e, t.entry_date, eb, t.exit_date, xb, adj)
                    .unwrap_or((t.exit_date, xb))
            }
            _ => (t.exit_date, xb),
        };

        let exit_spot = midcap
            .day(xd_eff)
            .and_then(|s| s.spot_bar(xb_eff))
            .map(|s| s[3] as f64 / 100.0);

        let (entry_spot, exit_spot) = match (entry_spot, exit_spot) {
            (Some(e), Some(x)) if e != 0.0 => (e, x),
            _ => {
                // No Midcap data → overlay degenerates to the NIFTY trade.
                push_combined(&mut out, t, 0.0, 0.0, 0, 0.0, 0.0, 0.0, 0.0, n_mae, n_mfe, &mut nav, &mut peak);
                continue;
            }
        };

        let no_of_days = (xd_eff - t.entry_date).num_days();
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

            // Carry-adjusted MAE/MFE over (entry_bar, effective-exit] minutes.
            // EOD (midcap_overlay.py:226,236): the carry on the hypothetical price
            // is ALWAYS positive (no position sign) — both f_entry and the per-day
            // carry use +cost; the BUY/SELL sign only flips which extreme is adverse.
            let f_entry = entry_spot * (1.0 + roll);
            let (mut max_fh, mut min_fl) = (f64::MIN, f64::MAX);
            let days = midcap.trading().days();
            if let (Ok(i0), Ok(i1)) =
                (days.binary_search(&t.entry_date), days.binary_search(&xd_eff))
            {
                for (di, day) in days.iter().enumerate().take(i1 + 1).skip(i0) {
                    let snap = match midcap.day(*day) {
                        Some(s) => s,
                        None => continue,
                    };
                    let start = if di == i0 { eb + 1 } else { 0 };
                    let end = if di == i1 { xb_eff } else { BARS_PER_DAY - 1 };
                    let cr = cost / 100.0 * ((xd_eff - *day).num_days() as f64) / 30.0;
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
    Overlay {
        trades: out,
        summary,
        midcap_symbol: cfg.symbol.clone(),
        midcap_mode_hypo: cfg.legs.iter().any(|l| l.mode == MidcapMode::Hypothetical),
    }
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
        segment: t.segment,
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
            opt: OptType::Ce, side: PosSide::Sell, strike_x100: 0, qty: 75, lots: 1,
            entry_minute: SS + eb, exit_minute: SS + xb, entry_spot_x100: spot_x100, exit_spot_x100: spot_x100,
            raw_entry_x100: 0, raw_exit_x100: 0, entry_x100: 0, exit_x100: 0,
            net_pnl_x100: net_x100, mae_pct: mae, mfe_pct: mfe, exit_reason: ExitReason::Time, roll_count: 0,
            segment: 0,
            strike_shift: None,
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
            spot_adjust: None,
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

    // Hypothetical (cost) Midcap MAE/MFE vs the EOD formula (midcap_overlay.py:
    // 226/236): carry on the hypothetical price is ALWAYS positive (no position
    // sign); position only flips which extreme is adverse. BUY leg here.
    #[test]
    fn overlay_hypothetical_cost_mae_mfe() {
        let root = std::env::temp_dir().join(format!("overlay_hyp_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let snap = root.join("MIDCPNIFTY/snapshots");
        std::fs::create_dir_all(&snap).unwrap();
        let d0 = NaiveDate::from_ymd_opt(2025, 1, 6).unwrap();
        let d1 = NaiveDate::from_ymd_opt(2025, 1, 7).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2025, 1, 8).unwrap();
        // D0: entry close 10000 @ bar5.
        let mut b0 = DaySnapshotBuilder::new("MIDCPNIFTY", to_days(d0), BARS_PER_DAY, SS);
        b0.set_spot(5, 1_000_000, 1_000_000, 1_000_000, 1_000_000);
        b0.write(&snap.join("2025-01-06.its2")).unwrap();
        // D1: bar100 high 10050, low 9900.
        let mut b1 = DaySnapshotBuilder::new("MIDCPNIFTY", to_days(d1), BARS_PER_DAY, SS);
        b1.set_spot(100, 1_000_000, 1_005_000, 990_000, 1_000_000);
        b1.write(&snap.join("2025-01-07.its2")).unwrap();
        // D2: bar200 high 10200/low 10100; bar360 exit close 10150.
        let mut b2 = DaySnapshotBuilder::new("MIDCPNIFTY", to_days(d2), BARS_PER_DAY, SS);
        b2.set_spot(200, 1_010_000, 1_020_000, 1_010_000, 1_015_000);
        b2.set_spot(360, 1_015_000, 1_015_000, 1_015_000, 1_015_000);
        b2.write(&snap.join("2025-01-08.its2")).unwrap();
        std::fs::write(root.join("MIDCPNIFTY/expiries.json"), b"{}").unwrap();
        let store = DataStore::open(&root, "MIDCPNIFTY").unwrap();

        // NIFTY trade spanning D0 bar5 -> D2 bar360.
        let mut row = leg_row(1, 0, 2_300_000, 0.0, 0.0, d0, 5, 360);
        row.exit_date = d2;
        let a = analyze(&[row.clone()]);
        let cfg = MidcapConfig {
            symbol: "MIDCPNIFTY".into(),
            legs: vec![MidcapLeg { mode: MidcapMode::Hypothetical, position: PosSide::Buy, cost_pct_per_month: 3.0 }],
            spot_adjust: None,
        };
        let ov = compute_overlay(&a, &[row], &store, &cfg);
        let c = &ov.trades[0];
        // roll = 3% * 2cal-days / 30 = 0.002 → f_entry = 10000*1.002 = 10020 (NO csign).
        // leg pnl% (BUY) = raw% + csign*roll = (150/10000) - 0.002 = 0.013 → 1.3%.
        assert!((c.midcap_leg_pnl_pct - 1.3).abs() < 1e-6, "leg%={}", c.midcap_leg_pnl_pct);
        // D1 carry cr=3%*1/30=0.001: high 10050*1.001=10060.05, low 9900*1.001=9909.9.
        // D2 carry cr=0: high 10200, low 10100. max_fh=10200, min_fl=9909.9.
        // BUY: MAE=(9909.9/10020-1)*100=-1.098802, MFE=(10200/10020-1)*100=1.796407.
        assert!((c.midcap_mae - (-1.0988024)).abs() < 1e-4, "mae={}", c.midcap_mae);
        assert!((c.midcap_mfe - 1.7964072).abs() < 1e-4, "mfe={}", c.midcap_mfe);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn overlay_midcap_spot_adjust_truncates() {
        let root = std::env::temp_dir().join(format!("overlay_msa_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let snap = root.join("MIDCPNIFTY/snapshots");
        std::fs::create_dir_all(&snap).unwrap();
        let day = NaiveDate::from_ymd_opt(2025, 1, 29).unwrap();
        // Midcap: entry bar5 = 10000; bar100 close 10060 (+0.6%, breaches +0.5% rise);
        // bar360 = 10100 (the un-truncated exit).
        let mut b = DaySnapshotBuilder::new("MIDCPNIFTY", to_days(day), BARS_PER_DAY, SS);
        b.set_spot(5, 1_000_000, 1_000_000, 1_000_000, 1_000_000);
        b.set_spot(100, 1_006_000, 1_006_000, 1_005_000, 1_006_000);
        b.set_spot(360, 1_010_000, 1_010_000, 1_009_000, 1_010_000);
        b.write(&snap.join("2025-01-29.its2")).unwrap();
        std::fs::write(root.join("MIDCPNIFTY/expiries.json"), b"{}").unwrap();
        let store = DataStore::open(&root, "MIDCPNIFTY").unwrap();

        let rows = vec![leg_row(1, 23000, 2_300_000, -0.5, 0.5, day, 5, 360)];
        let a = analyze(&rows);
        let cfg = MidcapConfig {
            symbol: "MIDCPNIFTY".into(),
            legs: vec![MidcapLeg { mode: MidcapMode::Spot, position: PosSide::Sell, cost_pct_per_month: 0.0 }],
            spot_adjust: Some(SpotAdjust { dir: SpotDir::Rise, basis: StopBasis::Pct, value: 0.5, reentry: false, max_reentries: None }),
        };
        let ov = compute_overlay(&a, &rows, &store, &cfg);
        let c = &ov.trades[0];
        // Exit truncated to bar100 (10060), not bar360 (10100).
        assert!((c.midcap_exit_spot - 10060.0).abs() < 1e-6, "exit_spot={}", c.midcap_exit_spot);
        // SELL, +0.6% move → midcap leg pnl% = -0.6%.
        assert!((c.midcap_leg_pnl_pct - (-0.6)).abs() < 1e-6, "pnl={}", c.midcap_leg_pnl_pct);
        // MAE/MFE over bars 6..=100: only bar100 (high 10060, low 10050) ÷ 10000.
        assert!((c.midcap_mae - (-0.6)).abs() < 1e-6, "mae={}", c.midcap_mae);
        assert!((c.midcap_mfe - (-0.5)).abs() < 1e-6, "mfe={}", c.midcap_mfe);
        let _ = std::fs::remove_dir_all(&root);
    }
}
