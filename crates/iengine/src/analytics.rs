//! Post-backtest analytics — EOD-parity formulas over the per-leg tradesheet.
//!
//! Per trade: net P&L, %P&L (÷ entry spot), CE/PE split, Net-MAE cross-pairing,
//! compounding NAV from 100, peak/DD/%DD, Lowest-NAV and Actual-Live-DD using
//! the **previous-trade peak** rule. Summary: totals, win/loss, CAGR, CAR/MDD.

use chrono::NaiveDate;

use idata::types::{OptType, PosSide};

use crate::engine::TradeLegRow;

/// Per-trade analytics row.
#[derive(Debug, Clone)]
pub struct TradeAnalytics {
    pub trade_id: u32,
    /// Spot-adjust segment index (0 = original/whole trade). Together with
    /// `trade_id` this identifies the NAV node the analytics belong to.
    pub segment: u32,
    pub entry_date: NaiveDate,
    pub exit_date: NaiveDate,
    pub entry_minute: u16,
    pub exit_minute: u16,
    /// Net P&L in POINTS (Σ leg points, no quantity multiplication — EOD convention).
    pub net_pnl: f64,
    pub pnl_pct: f64,
    /// CE / PE leg P&L in POINTS (Σ per option type).
    pub ce_pnl: f64,
    pub pe_pnl: f64,
    pub ce_pnl_pct: f64,
    pub pe_pnl_pct: f64,
    /// Underlying (index) move over the trade, in POINTS (exit spot − entry spot).
    pub spot_pnl: f64,
    pub final_mae: f64,
    /// The two Net-MAE cross-pairings (Final MAE = min of these).
    pub net_mae1: f64,
    pub net_mae2: f64,
    pub cumulative: f64,
    pub peak: f64,
    pub dd: f64,
    pub dd_pct: f64,
    pub lowest_nav: f64,
    pub live_dd: f64,
}

/// Strategy-level summary.
#[derive(Debug, Clone, Default)]
pub struct Summary {
    pub num_trades: usize,
    /// Total Net P&L in POINTS (Σ trade points — EOD convention, never rupees).
    pub total_pnl: f64,
    pub total_pnl_pct: f64,
    pub win_pct: f64,
    pub loss_pct: f64,
    pub avg_win_pct: f64,
    pub avg_loss_pct: f64,
    pub max_dd_pct: f64,
    pub cagr: f64,
    pub car_mdd: f64,
    pub live_dd_max: f64,
    pub live_dd_avg: f64,
    pub expectancy: f64,
    pub profit_factor: f64,
    pub reward_to_risk: f64,
    pub max_win_pct: f64,
    pub max_loss_pct: f64,
    pub max_win_streak: u32,
    pub max_loss_streak: u32,
    /// Outlier-stripped Live DD (most negative) excluding top-N & bottom-N
    /// trades by %P&L, for N = 1, 2, 3 (EOD metrics.py:168-306).
    pub outlier_live_dd: [f64; 3],
    /// Sum of the top-N (positive) and bottom-N (negative) %P&L trades.
    pub positive_outlier: [f64; 3],
    pub negative_outlier: [f64; 3],
}

#[derive(Debug, Clone, Default)]
pub struct Analysis {
    pub trades: Vec<TradeAnalytics>,
    pub summary: Summary,
}

/// One trade inside a patch (NAV re-based to 100 at the patch start).
#[derive(Debug, Clone)]
pub struct PatchTrade {
    pub trade_id: u32,
    pub entry_date: NaiveDate,
    pub exit_date: NaiveDate,
    pub pnl_pct: f64,
    pub cumulative: f64,
    pub peak: f64,
    pub dd_pct: f64,
    pub live_dd: f64,
}

/// A contiguous run of trades (split where a date gap exceeds the threshold),
/// with its NAV re-based to 100 and first-trade peak = 100 (EOD patch rule).
#[derive(Debug, Clone)]
pub struct Patch {
    pub index: usize,
    pub start: NaiveDate,
    pub end: NaiveDate,
    pub ret_pct: f64,
    pub max_dd_pct: f64,
    pub trades: Vec<PatchTrade>,
}

/// Split the (ordered) trades into gap-split patches; each patch's NAV restarts
/// at 100 with Live-DD on the previous-trade peak (first trade peak = 100).
pub fn patches(trades: &[TradeAnalytics], gap_days: i64) -> Vec<Patch> {
    let mut out: Vec<Patch> = Vec::new();
    let mut cur: Vec<PatchTrade> = Vec::new();
    let mut prev_exit: Option<NaiveDate> = None;
    let mut prev_cum: f64 = 100.0;
    let mut prev_peak: f64 = 100.0;

    let flush = |out: &mut Vec<Patch>, cur: &mut Vec<PatchTrade>| {
        if cur.is_empty() {
            return;
        }
        let max_dd = cur.iter().map(|t| t.dd_pct).fold(0.0, f64::min);
        let ret = cur.last().unwrap().cumulative - 100.0;
        out.push(Patch {
            index: out.len() + 1,
            start: cur.first().unwrap().entry_date,
            end: cur.last().unwrap().exit_date,
            ret_pct: ret,
            max_dd_pct: max_dd,
            trades: std::mem::take(cur),
        });
    };

    for t in trades {
        let gap = prev_exit.map(|p| (t.entry_date - p).num_days() > gap_days).unwrap_or(false);
        if gap {
            flush(&mut out, &mut cur);
            prev_cum = 100.0;
            prev_peak = 100.0;
        }
        let cumulative = prev_cum * (1.0 + t.pnl_pct / 100.0);
        let peak = prev_peak.max(cumulative);
        let dd_pct = if peak != 0.0 { (cumulative - peak) / peak * 100.0 } else { 0.0 };
        let lowest_nav = prev_cum * (1.0 + t.final_mae / 100.0);
        let live_dd = if prev_peak != 0.0 { (lowest_nav / prev_peak - 1.0) * 100.0 } else { 0.0 };
        cur.push(PatchTrade {
            trade_id: t.trade_id,
            entry_date: t.entry_date,
            exit_date: t.exit_date,
            pnl_pct: t.pnl_pct,
            cumulative,
            peak,
            dd_pct,
            live_dd,
        });
        prev_cum = cumulative;
        prev_peak = peak;
        prev_exit = Some(t.exit_date);
    }
    flush(&mut out, &mut cur);
    out
}

/// Bullish leg = profits when the underlying rises (CE buy / PE sell).
fn is_bullish(opt: OptType, side: PosSide) -> bool {
    matches!((opt, side), (OptType::Ce, PosSide::Buy) | (OptType::Pe, PosSide::Sell))
}

/// Compute full analytics from the per-leg tradesheet.
pub fn analyze(rows: &[TradeLegRow]) -> Analysis {
    if rows.is_empty() {
        return Analysis::default();
    }

    // Group legs by NAV node = (trade_id, spot-adjust segment). A normal trade
    // has a single segment (0), so node == trade and results are unchanged. A
    // spot-adjustment trade splits into one node per re-entry segment, each its
    // own NAV step (legs sharing a segment are simultaneous and stay combined).
    use std::collections::BTreeMap;
    let mut by_node: BTreeMap<(u32, u32), Vec<&TradeLegRow>> = BTreeMap::new();
    for r in rows {
        by_node.entry((r.trade_id, r.segment)).or_default().push(r);
    }

    // Order nodes chronologically by (first-leg entry date, entry minute, trade,
    // segment) so spot-adjust segments compound in execution order.
    let mut order: Vec<(u32, u32)> = by_node.keys().copied().collect();
    order.sort_by(|a, b| {
        let la = &by_node[a][0];
        let lb = &by_node[b][0];
        la.entry_date
            .cmp(&lb.entry_date)
            .then(la.entry_minute.cmp(&lb.entry_minute))
            .then(a.0.cmp(&b.0))
            .then(a.1.cmp(&b.1))
    });

    let mut trades: Vec<TradeAnalytics> = Vec::with_capacity(order.len());
    let mut prev_cum = 100.0f64;
    let mut prev_peak = 100.0f64;

    for node in order {
        let legs = &by_node[&node];
        let tid = node.0;
        let entry_spot = legs[0].entry_spot_x100 as f64; // hundredths
        let mut net_points_x100 = 0i64;
        let mut ce_points_x100 = 0i64;
        let mut pe_points_x100 = 0i64;
        let mut ce_pp = 0.0f64;
        let mut pe_pp = 0.0f64;
        // Net-MAE pairing accumulators.
        let (mut bull_mae, mut bull_mfe, mut bear_mae, mut bear_mfe) = (0.0, 0.0, 0.0, 0.0);

        for l in legs {
            net_points_x100 += l.net_pnl_x100;
            let leg_pct = if entry_spot != 0.0 {
                l.net_pnl_x100 as f64 / entry_spot * 100.0
            } else {
                0.0
            };
            match l.opt {
                OptType::Ce => {
                    ce_pp += leg_pct;
                    ce_points_x100 += l.net_pnl_x100;
                }
                OptType::Pe => {
                    pe_pp += leg_pct;
                    pe_points_x100 += l.net_pnl_x100;
                }
            }
            if is_bullish(l.opt, l.side) {
                bull_mae += l.mae_pct;
                bull_mfe += l.mfe_pct;
            } else {
                bear_mae += l.mae_pct;
                bear_mfe += l.mfe_pct;
            }
        }

        let pnl_pct = if entry_spot != 0.0 {
            net_points_x100 as f64 / entry_spot * 100.0
        } else {
            0.0
        };
        // Net MAE: min of the two cross-pairings.
        let nm1 = bull_mae + bear_mfe;
        let nm2 = bull_mfe + bear_mae;
        let final_mae = nm1.min(nm2);
        let spot_pnl = (legs[0].exit_spot_x100 - legs[0].entry_spot_x100) as f64 / 100.0;

        let cumulative = prev_cum * (1.0 + pnl_pct / 100.0);
        let peak = prev_peak.max(cumulative);
        let dd = cumulative - peak;
        let dd_pct = if peak != 0.0 { dd / peak * 100.0 } else { 0.0 };
        // Lowest NAV uses this trade's final MAE off the PREVIOUS cum/peak.
        let lowest_nav = prev_cum * (1.0 + final_mae / 100.0);
        let live_dd = if prev_peak != 0.0 {
            (lowest_nav / prev_peak - 1.0) * 100.0
        } else {
            0.0
        };

        trades.push(TradeAnalytics {
            trade_id: tid,
            segment: node.1,
            entry_date: legs[0].entry_date,
            exit_date: legs.iter().map(|l| l.exit_date).max().unwrap(),
            entry_minute: legs[0].entry_minute,
            exit_minute: legs.iter().map(|l| l.exit_minute).max().unwrap(),
            net_pnl: net_points_x100 as f64 / 100.0,
            pnl_pct,
            ce_pnl: ce_points_x100 as f64 / 100.0,
            pe_pnl: pe_points_x100 as f64 / 100.0,
            ce_pnl_pct: ce_pp,
            pe_pnl_pct: pe_pp,
            spot_pnl,
            final_mae,
            net_mae1: nm1,
            net_mae2: nm2,
            cumulative,
            peak,
            dd,
            dd_pct,
            lowest_nav,
            live_dd,
        });

        prev_cum = cumulative;
        prev_peak = peak;
    }

    let summary = summarize(&trades);
    Analysis { trades, summary }
}

fn summarize(trades: &[TradeAnalytics]) -> Summary {
    let n = trades.len();
    if n == 0 {
        return Summary::default();
    }
    let total_pnl: f64 = trades.iter().map(|t| t.net_pnl).sum();
    let total_pnl_pct: f64 = trades.iter().map(|t| t.pnl_pct).sum();
    let wins: Vec<f64> = trades.iter().map(|t| t.pnl_pct).filter(|p| *p > 0.0).collect();
    let losses: Vec<f64> = trades.iter().map(|t| t.pnl_pct).filter(|p| *p < 0.0).collect();
    let win_pct = wins.len() as f64 / n as f64 * 100.0;
    let loss_pct = losses.len() as f64 / n as f64 * 100.0;
    let avg_win_pct = if wins.is_empty() { 0.0 } else { wins.iter().sum::<f64>() / wins.len() as f64 };
    let avg_loss_pct = if losses.is_empty() { 0.0 } else { losses.iter().sum::<f64>() / losses.len() as f64 };
    let max_dd_pct = trades.iter().map(|t| t.dd_pct).fold(0.0, f64::min);

    let live_dds: Vec<f64> = trades.iter().map(|t| t.live_dd).collect();
    let live_dd_max = live_dds.iter().cloned().fold(0.0, f64::min);
    let live_dd_avg = live_dds.iter().sum::<f64>() / n as f64;

    // CAGR off the compounding NAV (EOD base.py:999-1006: years = max(days/365, 0.01)).
    let final_nav = trades.last().unwrap().cumulative;
    let span_days = (trades.last().unwrap().exit_date - trades[0].entry_date).num_days() as f64;
    let years = (span_days / 365.0).max(0.01);
    let cagr = ((final_nav / 100.0).powf(1.0 / years) - 1.0) * 100.0;
    let car_mdd = if max_dd_pct.abs() > 1e-9 { (cagr / 100.0) / max_dd_pct.abs() } else { 0.0 };

    // Profit factor & reward:risk use Net P&L (points), not %P&L (EOD base.py:972).
    let wins_pts: Vec<f64> = trades.iter().map(|t| t.net_pnl).filter(|p| *p > 0.0).collect();
    let losses_pts: Vec<f64> = trades.iter().map(|t| t.net_pnl).filter(|p| *p < 0.0).collect();
    let gross_win: f64 = wins_pts.iter().sum();
    let gross_loss: f64 = losses_pts.iter().sum::<f64>().abs();
    let profit_factor = if gross_loss > 1e-9 {
        gross_win / gross_loss
    } else if gross_win > 0.0 {
        999.99
    } else {
        0.0
    };
    let avg_win_pts = if wins_pts.is_empty() { 0.0 } else { gross_win / wins_pts.len() as f64 };
    let avg_loss_pts = if losses_pts.is_empty() { 0.0 } else { -gross_loss / losses_pts.len() as f64 };
    let reward_to_risk = if avg_loss_pts.abs() > 1e-9 { avg_win_pts.abs() / avg_loss_pts.abs() } else { 0.0 };
    // Expectancy (EOD base.py:1065): (avgWin%/|avgLoss%|)*(win%/100) - (loss%/100).
    let exp_ratio = if avg_loss_pct.abs() > 1e-9 { avg_win_pct / avg_loss_pct.abs() } else { 0.0 };
    let expectancy = exp_ratio * (win_pct / 100.0) - (loss_pct / 100.0);
    let max_win_pct = wins.iter().cloned().fold(0.0, f64::max);
    let max_loss_pct = losses.iter().cloned().fold(0.0, f64::min);
    // win/loss streaks (chronological).
    let (mut mw, mut ml2, mut cw, mut clo) = (0u32, 0u32, 0u32, 0u32);
    for t in trades {
        if t.pnl_pct > 0.0 { cw += 1; clo = 0; } else if t.pnl_pct < 0.0 { clo += 1; cw = 0; }
        mw = mw.max(cw); ml2 = ml2.max(clo);
    }

    // Outlier analysis: rank by %P&L; for N=1,2,3 strip the top-N and bottom-N
    // trades, rebuild the NAV chain over the rest and take the worst Live DD.
    let mut ranked: Vec<usize> = (0..n).collect();
    ranked.sort_by(|&a, &b| trades[a].pnl_pct.partial_cmp(&trades[b].pnl_pct).unwrap_or(std::cmp::Ordering::Equal));
    let mut outlier_live_dd = [0.0f64; 3];
    let mut positive_outlier = [0.0f64; 3];
    let mut negative_outlier = [0.0f64; 3];
    for k in 0..3 {
        let nn = k + 1;
        positive_outlier[k] = ranked.iter().rev().take(nn).map(|&i| trades[i].pnl_pct).sum();
        negative_outlier[k] = ranked.iter().take(nn).map(|&i| trades[i].pnl_pct).sum();
        if n > 2 * nn {
            use std::collections::HashSet;
            let mut excl: HashSet<usize> = HashSet::new();
            for &i in ranked.iter().take(nn) { excl.insert(i); }
            for &i in ranked.iter().rev().take(nn) { excl.insert(i); }
            let (mut pc, mut pp, mut worst) = (100.0f64, 100.0f64, 0.0f64);
            for (i, t) in trades.iter().enumerate() {
                if excl.contains(&i) { continue; }
                let cum = pc * (1.0 + t.pnl_pct / 100.0);
                let peak = pp.max(cum);
                let lowest = pc * (1.0 + t.final_mae / 100.0);
                let ldd = if pp != 0.0 { (lowest / pp - 1.0) * 100.0 } else { 0.0 };
                worst = worst.min(ldd);
                pc = cum;
                pp = peak;
            }
            outlier_live_dd[k] = worst;
        }
    }

    Summary {
        num_trades: n,
        total_pnl,
        total_pnl_pct,
        win_pct,
        loss_pct,
        avg_win_pct,
        avg_loss_pct,
        max_dd_pct,
        cagr,
        car_mdd,
        live_dd_max,
        live_dd_avg,
        expectancy,
        profit_factor,
        reward_to_risk,
        max_win_pct,
        max_loss_pct,
        max_win_streak: mw,
        max_loss_streak: ml2,
        outlier_live_dd,
        positive_outlier,
        negative_outlier,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::ExitReason;

    fn leg(trade: u32, opt: OptType, side: PosSide, net_x100: i64, spot_x100: i64, mae: f64, mfe: f64, day: (i32, u32, u32)) -> TradeLegRow {
        let d = NaiveDate::from_ymd_opt(day.0, day.1, day.2).unwrap();
        TradeLegRow {
            trade_id: trade,
            leg_id: 1,
            entry_date: d,
            exit_date: d,
            expiry: d,
            opt,
            side,
            strike_x100: 0,
            qty: 75,
            lots: 1,
            entry_minute: 0,
            exit_minute: 0,
            entry_spot_x100: spot_x100,
            exit_spot_x100: spot_x100,
            raw_entry_x100: 0,
            raw_exit_x100: 0,
            entry_x100: 0,
            exit_x100: 0,
            net_pnl_x100: net_x100,
            mae_pct: mae,
            mfe_pct: mfe,
            exit_reason: ExitReason::Time,
            roll_count: 0,
            segment: 0,
            strike_shift: None,
        }
    }

    #[test]
    fn cumulative_and_live_dd() {
        // Two trades, single CE-sell leg each. Spot 10000 (=100.00). net 200 → +2%.
        let rows = vec![
            leg(1, OptType::Ce, PosSide::Sell, 200, 1_000_000, -5.0, 1.0, (2025, 1, 1)),
            leg(2, OptType::Ce, PosSide::Sell, 300, 1_000_000, -3.0, 2.0, (2025, 1, 2)),
        ];
        let a = analyze(&rows);
        assert_eq!(a.trades.len(), 2);
        // pnl_pct: 200/1_000_000*100 = 0.02% ... small; use bigger to be meaningful.
        // Trade1 cum = 100*(1+0.0002)=100.02; trade2 from there.
        let t1 = &a.trades[0];
        assert!((t1.pnl_pct - 0.02).abs() < 1e-9);
        // final_mae bearish (CE sell) → nm1 = bear_mfe = +1; nm2 = bear_mae = -5; min = -5
        assert!((t1.final_mae - (-5.0)).abs() < 1e-9);
        // lowest_nav = 100 * (1 - 0.05) = 95; live_dd = (95/100-1)*100 = -5
        assert!((t1.lowest_nav - 95.0).abs() < 1e-9);
        assert!((t1.live_dd - (-5.0)).abs() < 1e-9);
        assert_eq!(a.summary.num_trades, 2);
        assert!((a.summary.live_dd_max - (-5.0)).abs() < 1e-9);
    }

    #[test]
    fn straddle_net_mae_pairing() {
        // CE sell + PE sell (both bearish & bullish resp.? CE sell=bearish, PE sell=bullish)
        // bull = PE sell: mae=-2, mfe=+3 ; bear = CE sell: mae=-4, mfe=+1
        // nm1 = bull_mae + bear_mfe = -2 + 1 = -1 ; nm2 = bull_mfe + bear_mae = 3 + -4 = -1 ; min -1
        let rows = vec![
            leg(1, OptType::Ce, PosSide::Sell, 100, 1_000_000, -4.0, 1.0, (2025, 1, 1)),
            leg(1, OptType::Pe, PosSide::Sell, 100, 1_000_000, -2.0, 3.0, (2025, 1, 1)),
        ];
        let a = analyze(&rows);
        assert_eq!(a.trades.len(), 1);
        assert!((a.trades[0].final_mae - (-1.0)).abs() < 1e-9);
    }
}
