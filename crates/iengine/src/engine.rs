//! Single-strategy intraday backtest (Phase 2 core + Phase 3 per-leg stops).
//!
//! Schedules each trade by EOD DTE math, fills at the 1-minute candle close of
//! the entry/exit time, applies EOD slippage, and scans the holding window
//! minute-by-minute for SL / target / trailing-stop hits using each candle's
//! High–Low (AlgoTest convention). Pure + deterministic: I/O only via the
//! read-only `DataStore`.

use chrono::NaiveDate;

use idata::calendar::ExpiryKind;
use idata::dates::to_days;
use idata::snapshot::SnapshotReader;
use idata::types::{OptType, PosSide, BARS_PER_DAY};
use idata::DataStore;

use crate::strategy::{
    ExpiryType, Leg, OverallBasis, OverallStop, Segment, SpotAdjust, SpotDir, StopBasis, StopLevel,
    StopSpec, StrikeMode, Strategy, TrailSpec,
};

/// Auxiliary data stores for underlying legs (futures, Midcap-100).
#[derive(Default)]
pub struct AuxStores {
    pub futures: Option<DataStore>,
    pub midcap100: Option<DataStore>,
}

impl AuxStores {
    pub fn none() -> Self {
        Self::default()
    }
    /// Open the aux stores a strategy needs (futures `{symbol}_FUT`, Midcap-100).
    pub fn open(data_dir: &std::path::Path, strat: &Strategy) -> Self {
        let needs_fut = strat.legs.iter().any(|l| l.segment == Segment::Futures);
        let needs_mc = strat.legs.iter().any(|l| l.segment == Segment::Midcap100);
        AuxStores {
            futures: if needs_fut {
                DataStore::open(data_dir, &format!("{}_FUT", strat.symbol)).ok()
            } else {
                None
            },
            midcap100: if needs_mc {
                DataStore::open(data_dir, "NIFTYMIDCAP100").ok()
            } else {
                None
            },
        }
    }
}

/// Why a trade leg exited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    /// Scheduled time/DTE exit.
    Time,
    StopLoss,
    Target,
    TrailingStop,
    /// Portfolio-level stop / target (whole trade exits together).
    OverallSl,
    OverallTarget,
    /// Underlying spot adjustment (whole trade exits together).
    SpotAdjust,
    /// Square-off COMPLETE: collateral exit forced by another leg's SL/target.
    CompleteStopLoss,
    CompleteTarget,
    /// Filter/segment window ended before the trade's natural expiry — the open
    /// trade is squared off on the segment's last trading day; no re-entry after.
    FilterEnd,
    /// Re-entry rollover boundary: the trade reached its scheduled exit on the
    /// next expiry and the chain rolls into the following contract.
    Rollover,
}

/// One priced leg of one trade.
#[derive(Debug, Clone)]
pub struct TradeLegRow {
    pub trade_id: u32,
    pub leg_id: u32,
    pub entry_date: NaiveDate,
    pub exit_date: NaiveDate,
    pub expiry: NaiveDate,
    pub opt: OptType,
    pub side: PosSide,
    pub strike_x100: i64,
    pub qty: i64,
    pub entry_minute: u16,
    pub exit_minute: u16,
    pub entry_spot_x100: i64,
    pub exit_spot_x100: i64,
    pub raw_entry_x100: i64,
    pub raw_exit_x100: i64,
    pub entry_x100: i64,
    pub exit_x100: i64,
    /// Per-unit P&L in price-points (`*100`). Rupee P&L = this/100 * qty.
    pub net_pnl_x100: i64,
    /// Max adverse / favorable excursion, percent of entry spot (EOD convention).
    pub mae_pct: f64,
    pub mfe_pct: f64,
    pub exit_reason: ExitReason,
    /// Number of rollovers applied (Index label suffix: R, R2, …). 0 = no roll.
    pub roll_count: u32,
    /// Spot-adjustment segment index within the trade: 0 = original entry,
    /// 1,2,… = successive same-cycle re-entries. Each distinct segment is its
    /// own NAV node in analytics (legs sharing a segment are simultaneous).
    pub segment: u32,
}

/// Backtest output.
#[derive(Debug, Default)]
pub struct BacktestResult {
    pub rows: Vec<TradeLegRow>,
    /// Trades skipped for missing entry/exit/spot data.
    pub skipped: u32,
}

/// Apply EOD-identical slippage to a price (`*100`).
fn apply_slippage(px_x100: i64, side: PosSide, is_entry: bool, pct: f64) -> i64 {
    let p = pct.clamp(0.0, 100.0) / 100.0;
    let is_sell = side == PosSide::Sell;
    let factor = if is_entry {
        if is_sell {
            1.0 - p
        } else {
            1.0 + p
        }
    } else if is_sell {
        1.0 + p
    } else {
        1.0 - p
    };
    (px_x100 as f64 * factor).round() as i64
}

/// Index of the strike nearest to `v` in an ascending list.
fn nearest_idx(strikes: &[i64], v: i64) -> Option<usize> {
    if strikes.is_empty() {
        return None;
    }
    let p = strikes.partition_point(|s| *s < v);
    if p == 0 {
        Some(0)
    } else if p >= strikes.len() {
        Some(strikes.len() - 1)
    } else if v - strikes[p - 1] <= strikes[p] - v {
        Some(p - 1)
    } else {
        Some(p)
    }
}

/// Strike step (x100), derived as the smallest positive gap in the grid.
/// Matches the EOD fixed interval table for standard indices (NIFTY 50, etc.).
fn grid_interval(strikes: &[i64]) -> i64 {
    let mut step = i64::MAX;
    for w in strikes.windows(2) {
        let d = w[1] - w[0];
        if d > 0 && d < step {
            step = d;
        }
    }
    if step == i64::MAX {
        0
    } else {
        step
    }
}

/// ATM strike value (x100) per EOD: `round(spot/interval)*interval` with
/// banker's rounding (round-half-to-even — Python `round()`).
fn atm_value(strikes: &[i64], spot_x100: i64, interval: i64) -> Option<i64> {
    if interval <= 0 {
        return strikes.get(nearest_idx(strikes, spot_x100)?).copied();
    }
    let q = spot_x100 as f64 / interval as f64;
    Some((q.round_ties_even() as i64) * interval)
}

/// Snap a target strike value to the nearest strike that exists in the grid.
fn snap_to_grid(strikes: &[i64], target: i64) -> Option<i64> {
    strikes.get(nearest_idx(strikes, target)?).copied()
}

/// Resolve ATM-relative strike modes off the ladder. Returns `None` for the
/// premium-based modes (handled by [`resolve_strike`]).
fn resolve_offset_strike(
    strikes: &[i64],
    spot_x100: i64,
    opt: OptType,
    mode: StrikeMode,
    interval: i64,
) -> Option<i64> {
    let atm = atm_value(strikes, spot_x100, interval)?;
    // EOD computes strike VALUES (atm ± N*interval), then snaps to the grid.
    let target: i64 = match mode {
        StrikeMode::Atm => atm,
        StrikeMode::Otm(n) => match opt {
            OptType::Ce => atm + n as i64 * interval,
            OptType::Pe => atm - n as i64 * interval,
        },
        StrikeMode::Itm(n) => match opt {
            OptType::Ce => atm - n as i64 * interval,
            OptType::Pe => atm + n as i64 * interval,
        },
        StrikeMode::PctOfAtm { pct, dir } => {
            // shift = spot*|pct|/100; snap raw to interval via banker's rounding.
            let raw = spot_x100 as f64 * (1.0 + dir as f64 * pct / 100.0);
            if interval > 0 {
                ((raw / interval as f64).round_ties_even() as i64) * interval
            } else {
                raw.round() as i64
            }
        }
        _ => return None,
    };
    snap_to_grid(strikes, target)
}

/// Pick the strike whose premium is closest to `target_x100`, EOD tie-breaks:
/// nearest to ATM, then CE prefers higher / PE prefers lower strike.
fn pick_by_premium(
    chain: &[(i64, i64)],
    target_x100: i64,
    atm_strike: i64,
    opt: OptType,
) -> Option<i64> {
    chain
        .iter()
        .min_by(|a, b| {
            (a.1 - target_x100)
                .abs()
                .cmp(&(b.1 - target_x100).abs())
                .then((a.0 - atm_strike).abs().cmp(&(b.0 - atm_strike).abs()))
                .then(match opt {
                    OptType::Ce => b.0.cmp(&a.0), // prefer higher strike
                    OptType::Pe => a.0.cmp(&b.0), // prefer lower strike
                })
        })
        .map(|x| x.0)
}

/// Resolve a leg's strike, including premium-based modes (which read the chain
/// at the entry minute from the snapshot). `gap_x100` overrides the strike step
/// (0 = derive from the grid); `buffer` shifts the resolved strike (CE up, PE
/// down) to the grid.
#[allow(clippy::too_many_arguments)]
fn resolve_strike(
    snap: &SnapshotReader,
    exp_days: i32,
    bar: u16,
    spot_x100: i64,
    opt: OptType,
    mode: StrikeMode,
    gap_x100: i64,
    buffer: Option<crate::strategy::StrikeBuffer>,
) -> Option<i64> {
    let strikes = snap.strikes_for(exp_days);
    if strikes.is_empty() {
        return None;
    }
    let interval = if gap_x100 > 0 { gap_x100 } else { grid_interval(strikes) };

    let base = resolve_strike_base(snap, strikes, exp_days, bar, spot_x100, opt, mode, interval)?;
    // Strike buffer: shift by pct, CE rounds UP (ceil), PE rounds DOWN (floor).
    match buffer {
        Some(b) if b.pct != 0.0 && interval > 0 => {
            let shifted = base as f64 * (1.0 + b.pct / 100.0);
            let snapped = match opt {
                OptType::Ce => ((shifted / interval as f64).ceil() as i64) * interval,
                OptType::Pe => ((shifted / interval as f64).floor() as i64) * interval,
            };
            snap_to_grid(strikes, snapped)
        }
        _ => Some(base),
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_strike_base(
    snap: &SnapshotReader,
    strikes: &[i64],
    exp_days: i32,
    bar: u16,
    spot_x100: i64,
    opt: OptType,
    mode: StrikeMode,
    interval: i64,
) -> Option<i64> {
    // Offset modes first.
    if let Some(s) = resolve_offset_strike(strikes, spot_x100, opt, mode, interval) {
        return Some(s);
    }
    // ATM reference (banker's-rounded value snapped to an existing strike).
    let atm_strike = snap_to_grid(strikes, atm_value(strikes, spot_x100, interval)?)?;

    // Premium of every strike for this option at the entry minute.
    let chain: Vec<(i64, i64)> = strikes
        .iter()
        .filter_map(|s| snap.contract_bar(exp_days, *s, opt, bar).map(|b| (*s, b.close as i64)))
        .collect();
    if chain.is_empty() {
        return None;
    }

    // ATM straddle premium (for straddle-based modes).
    let straddle = || -> Option<i64> {
        let ce = snap.contract_bar(exp_days, atm_strike, OptType::Ce, bar)?.close as i64;
        let pe = snap.contract_bar(exp_days, atm_strike, OptType::Pe, bar)?.close as i64;
        Some(ce + pe)
    };

    match mode {
        StrikeMode::ClosestPremium(t) => {
            pick_closest_premium(&chain, (t * 100.0).round() as i64, opt)
        }
        StrikeMode::PremiumGte(t) => {
            let tx = (t * 100.0).round() as i64;
            let f: Vec<(i64, i64)> = chain.iter().copied().filter(|(_, p)| *p >= tx).collect();
            pick_by_premium(&f, tx, atm_strike, opt)
        }
        StrikeMode::PremiumLte(t) => {
            let tx = (t * 100.0).round() as i64;
            let f: Vec<(i64, i64)> = chain.iter().copied().filter(|(_, p)| *p <= tx).collect();
            pick_by_premium(&f, tx, atm_strike, opt)
        }
        StrikeMode::PremiumRange { lower, upper } => {
            let (lo, hi) = ((lower * 100.0).round() as i64, (upper * 100.0).round() as i64);
            let f: Vec<(i64, i64)> =
                chain.iter().copied().filter(|(_, p)| *p >= lo && *p <= hi).collect();
            pick_by_premium(&f, hi, atm_strike, opt) // closest to upper
        }
        StrikeMode::StraddleWidth { mult, dir } => {
            let s = straddle()?;
            let raw = atm_strike as f64 + mult * s as f64 * dir as f64;
            let target = if interval > 0 {
                ((raw / interval as f64).round_ties_even() as i64) * interval
            } else {
                raw.round() as i64
            };
            snap_to_grid(strikes, target)
        }
        StrikeMode::AtmStraddlePremPct(pct) => {
            let s = straddle()?;
            let target = (pct / 100.0 * s as f64).round() as i64;
            pick_closest_premium(&chain, target, opt)
        }
        // SYNTHETIC_FUTURE: strike minimizing |CE − PE| (EOD gae.py:1178-1200).
        StrikeMode::SyntheticFuture => strikes
            .iter()
            .filter_map(|s| {
                let ce = snap.contract_bar(exp_days, *s, OptType::Ce, bar)?.close as i64;
                let pe = snap.contract_bar(exp_days, *s, OptType::Pe, bar)?.close as i64;
                Some((*s, (ce - pe).abs()))
            })
            .min_by(|a, b| a.1.cmp(&b.1).then((a.0 - spot_x100).abs().cmp(&(b.0 - spot_x100).abs())))
            .map(|x| x.0),
        _ => None,
    }
}

/// CLOSEST_PREMIUM pick (EOD base.py:3292-3344): min |prem - target|; on a tie,
/// CE prefers the HIGHER strike, PE the LOWER strike.
fn pick_closest_premium(chain: &[(i64, i64)], target_x100: i64, opt: OptType) -> Option<i64> {
    chain
        .iter()
        .min_by(|a, b| {
            (a.1 - target_x100)
                .abs()
                .cmp(&(b.1 - target_x100).abs())
                .then(match opt {
                    OptType::Ce => b.0.cmp(&a.0), // prefer higher strike
                    OptType::Pe => a.0.cmp(&b.0), // prefer lower strike
                })
        })
        .map(|x| x.0)
}

/// A premium amount (`*100`) for a basis and a pct/points spec. Underlying
/// bases are handled on the spot path in `scan_exit`, not here (return 0).
fn amount_x100(basis_x100: i64, basis: StopBasis, value: f64) -> i64 {
    match basis {
        StopBasis::Pct => (basis_x100 as f64 * value / 100.0).round() as i64,
        StopBasis::Points => (value * 100.0).round() as i64,
        StopBasis::UnderlyingPts | StopBasis::UnderlyingPct => 0,
    }
}

/// Whether a RISE in the underlying is adverse (a loss) for this leg.
fn adverse_on_rise(opt: OptType, side: PosSide) -> bool {
    matches!((opt, side), (OptType::Ce, PosSide::Sell) | (OptType::Pe, PosSide::Buy))
}

/// Underlying threshold in spot points (`*100`) for an underlying-basis level.
fn underlying_thr_x100(entry_spot_x100: i64, basis: StopBasis, value: f64) -> i64 {
    match basis {
        StopBasis::UnderlyingPct => (entry_spot_x100 as f64 * value / 100.0).round() as i64,
        _ => (value * 100.0).round() as i64, // UnderlyingPts
    }
}

/// Stop-loss / target price levels (`*100`) for a leg, given the entry basis.
fn sl_price(basis_x100: i64, side: PosSide, lvl: StopLevel) -> i64 {
    let a = amount_x100(basis_x100, lvl.basis, lvl.value);
    match side {
        PosSide::Sell => basis_x100 + a, // loss when premium rises
        PosSide::Buy => basis_x100 - a,  // loss when premium falls
    }
}
fn target_price(basis_x100: i64, side: PosSide, lvl: StopLevel) -> i64 {
    let a = amount_x100(basis_x100, lvl.basis, lvl.value);
    match side {
        PosSide::Sell => basis_x100 - a,
        PosSide::Buy => basis_x100 + a,
    }
}

struct ExitOutcome {
    day: NaiveDate,
    bar: u16,
    raw_px_x100: i64,
    reason: ExitReason,
    /// Max High / min Low of the option over the holding window (`*100`).
    max_high: i64,
    min_low: i64,
}

/// Scan the holding window for a stop/target/trail hit; otherwise the scheduled
/// exit. `basis_x100` is the (post-slippage) entry premium. Returns `None` only
/// when the scheduled exit is reached but its candle has no data.
#[allow(clippy::too_many_arguments)]
fn scan_exit(
    store: &DataStore,
    exp_days: i32,
    strike_x100: i64,
    opt: OptType,
    side: PosSide,
    basis_x100: i64,
    entry_spot_x100: i64,
    entry_day: NaiveDate,
    entry_bar: u16,
    exit_day: NaiveDate,
    exit_bar: u16,
    stop: &StopSpec,
    scheduled_close: Option<i64>,
) -> Option<ExitOutcome> {
    // Premium SL/target levels (only for premium bases; underlying handled below).
    let sl_premium = stop.sl.filter(|l| !l.basis.is_underlying()).map(|l| sl_price(basis_x100, side, l));
    let tgt_premium = stop.target.filter(|l| !l.basis.is_underlying()).map(|l| target_price(basis_x100, side, l));
    // Underlying SL/target: (threshold_x100, rise_is_adverse-for-this-check).
    let adv_rise = adverse_on_rise(opt, side);
    let sl_ul = stop.sl.filter(|l| l.basis.is_underlying())
        .map(|l| underlying_thr_x100(entry_spot_x100, l.basis, l.value));
    let tgt_ul = stop.target.filter(|l| l.basis.is_underlying())
        .map(|l| underlying_thr_x100(entry_spot_x100, l.basis, l.value));
    // SL-with-buffer level (premium basis).
    let slb = stop.sl_buffer.filter(|b| !b.basis.is_underlying())
        .map(|b| (sl_price(basis_x100, side, StopLevel { basis: b.basis, value: b.value }), b.buffer_pct));
    // Breakeven trigger amount (premium basis) + armed flag.
    let be_trigger = stop.breakeven.filter(|b| !b.basis.is_underlying())
        .map(|b| amount_x100(basis_x100, b.basis, b.trigger));
    let mut be_armed = false;

    let mut best: Option<i64> = None; // most-favorable premium extreme (trail + breakeven)
    let mut mh = i64::MIN;
    let mut ml = i64::MAX;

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
            let c = match snap.contract_bar(exp_days, strike_x100, opt, bar) {
                Some(c) => c,
                None => continue,
            };
            let (op, hi, lo, cl) = (c.open as i64, c.high as i64, c.low as i64, c.close as i64);
            mh = mh.max(hi);
            ml = ml.min(lo);
            update_best(&mut best, side, hi, lo);

            // Breakeven arming (premium favorable move past the trigger).
            if let (Some(tr), Some(b)) = (be_trigger, best) {
                let favorable = match side {
                    PosSide::Sell => basis_x100 - b,
                    PosSide::Buy => b - basis_x100,
                };
                if favorable >= tr {
                    be_armed = true;
                }
            }

            // 1) Stop-loss (priority). Buffer > underlying > plain/breakeven.
            if let Some((slp, bpct)) = slb {
                if let Some(o) = sl_buffer_exit(side, op, hi, lo, slp, bpct) {
                    return Some(ExitOutcome { day: *day, bar, raw_px_x100: o, reason: ExitReason::StopLoss, max_high: mh, min_low: ml });
                }
            } else if let Some(thr) = sl_ul {
                if let Some(sp) = snap.spot_bar(bar) {
                    let (shi, slo) = (sp[1] as i64, sp[2] as i64);
                    let hit = if adv_rise { shi - entry_spot_x100 >= thr } else { entry_spot_x100 - slo >= thr };
                    if hit {
                        return Some(ExitOutcome { day: *day, bar, raw_px_x100: cl, reason: ExitReason::StopLoss, max_high: mh, min_low: ml });
                    }
                }
            } else {
                // Plain premium SL; breakeven (once armed) tightens the level to entry.
                let level = if be_armed { Some(basis_x100) } else { sl_premium };
                if let Some(slp) = level {
                    let hit = match side {
                        PosSide::Sell => hi >= slp,
                        PosSide::Buy => lo <= slp,
                    };
                    if hit {
                        return Some(ExitOutcome { day: *day, bar, raw_px_x100: slp, reason: ExitReason::StopLoss, max_high: mh, min_low: ml });
                    }
                }
            }

            // 2) Trailing stop.
            if let Some(tr) = stop.trail {
                if let Some(level) = trail_stop_level(basis_x100, side, best, tr) {
                    let hit = match side {
                        PosSide::Sell => hi >= level,
                        PosSide::Buy => lo <= level,
                    };
                    if hit {
                        return Some(ExitOutcome { day: *day, bar, raw_px_x100: level, reason: ExitReason::TrailingStop, max_high: mh, min_low: ml });
                    }
                }
            }

            // 3) Target (premium or underlying).
            if let Some(tp) = tgt_premium {
                let hit = match side {
                    PosSide::Sell => lo <= tp,
                    PosSide::Buy => hi >= tp,
                };
                if hit {
                    return Some(ExitOutcome { day: *day, bar, raw_px_x100: tp, reason: ExitReason::Target, max_high: mh, min_low: ml });
                }
            } else if let Some(thr) = tgt_ul {
                if let Some(sp) = snap.spot_bar(bar) {
                    let (shi, slo) = (sp[1] as i64, sp[2] as i64);
                    // Favorable = opposite of adverse direction.
                    let hit = if adv_rise { entry_spot_x100 - slo >= thr } else { shi - entry_spot_x100 >= thr };
                    if hit {
                        return Some(ExitOutcome { day: *day, bar, raw_px_x100: cl, reason: ExitReason::Target, max_high: mh, min_low: ml });
                    }
                }
            }
        }
    }

    scheduled_close.map(|c| ExitOutcome {
        day: exit_day,
        bar: exit_bar,
        raw_px_x100: c,
        reason: ExitReason::Time,
        max_high: if mh == i64::MIN { c } else { mh },
        min_low: if ml == i64::MAX { c } else { ml },
    })
}

/// SL-with-buffer fill (EOD gae.py:2353-2392), adapted to a 1-minute bar. On a
/// gap (bar opens past the SL) the fill is `open*(1±buffer_pct/100)` clamped to
/// the bar's high/low; on an intraday cross the fill is the SL level. `None` = no hit.
fn sl_buffer_exit(side: PosSide, open: i64, high: i64, low: i64, sl_price: i64, buffer_pct: f64) -> Option<i64> {
    match side {
        PosSide::Sell => {
            if open > sl_price {
                let buffered = (open as f64 * (1.0 + buffer_pct / 100.0)).round() as i64;
                Some(buffered.min(high))
            } else if high >= sl_price {
                Some(sl_price)
            } else {
                None
            }
        }
        PosSide::Buy => {
            if open < sl_price {
                let buffered = (open as f64 * (1.0 - buffer_pct / 100.0)).round() as i64;
                Some(buffered.max(low))
            } else if low <= sl_price {
                Some(sl_price)
            } else {
                None
            }
        }
    }
}

fn update_best(best: &mut Option<i64>, side: PosSide, hi: i64, lo: i64) {
    let candidate = match side {
        PosSide::Sell => lo, // favorable = premium falls
        PosSide::Buy => hi,
    };
    *best = Some(match (*best, side) {
        (None, _) => candidate,
        (Some(b), PosSide::Sell) => b.min(candidate),
        (Some(b), PosSide::Buy) => b.max(candidate),
    });
}

/// Trailing-stop price level once armed, else `None`.
fn trail_stop_level(basis_x100: i64, side: PosSide, best: Option<i64>, tr: TrailSpec) -> Option<i64> {
    let best = best?;
    let trigger = amount_x100(basis_x100, tr.basis, tr.trigger);
    let trail = amount_x100(basis_x100, tr.basis, tr.trail);
    match side {
        PosSide::Sell => {
            let favorable = basis_x100 - best; // premium fell this much
            if favorable >= trigger {
                Some(best + trail)
            } else {
                None
            }
        }
        PosSide::Buy => {
            let favorable = best - basis_x100;
            if favorable >= trigger {
                Some(best - trail)
            } else {
                None
            }
        }
    }
}

/// Base expiry cycle to iterate for a leg's expiry type. Weekly/NextWeekly
/// iterate every expiry; Monthly/NextMonthly iterate the monthlies.
fn cycle_expiries(store: &DataStore, leg: &Leg) -> Vec<NaiveDate> {
    let cal = store.expiries();
    match leg.expiry {
        ExpiryType::Weekly | ExpiryType::NextWeekly => cal.all().to_vec(),
        ExpiryType::Monthly | ExpiryType::NextMonthly => cal
            .all()
            .iter()
            .copied()
            .filter(|e| cal.kind(*e) == Some(ExpiryKind::Monthly))
            .collect(),
    }
}

/// Next expiry of the leg's type strictly after `after` (for rollover).
fn next_expiry_of_type(
    cal: &idata::ExpiryCalendar,
    after: NaiveDate,
    et: ExpiryType,
) -> Option<NaiveDate> {
    match et {
        ExpiryType::Weekly | ExpiryType::NextWeekly => cal.all().iter().copied().find(|e| *e > after),
        ExpiryType::Monthly | ExpiryType::NextMonthly => cal
            .all()
            .iter()
            .copied()
            .find(|e| *e > after && cal.kind(*e) == Some(ExpiryKind::Monthly)),
    }
}

/// Apply rollover: while the traded expiry is within `rollover_min_days` of the
/// entry day, roll to the next expiry of the same type. Returns the rolled
/// expiry and the number of rolls (for the R/R2 index label).
fn rolled_expiry(store: &DataStore, strat: &Strategy, leg: &Leg, mut expiry: NaiveDate) -> (NaiveDate, u32) {
    let mut rolls = 0u32;
    if let Some(min) = strat.rollover_min_days {
        // Entry day is FIXED from the original expiry; roll the contract forward
        // while that entry is within `min` days of the (rolling) expiry.
        if let Some(ed) = store.trading().trading_day_before(expiry, leg.entry.days_before_expiry) {
            while rolls < 12 && (expiry - ed).num_days() <= min as i64 {
                match next_expiry_of_type(store.expiries(), expiry, leg.expiry) {
                    Some(next) => {
                        expiry = next;
                        rolls += 1;
                    }
                    None => break,
                }
            }
        }
    }
    (expiry, rolls)
}

/// Expiry the leg's ENTRY day is anchored to (EOD gae.py:3647-3661): for
/// next-type legs entry anchors to the CURRENT expiry while the contract/exit
/// anchor to the NEXT expiry.
fn entry_anchor_expiry(
    cal: &idata::ExpiryCalendar,
    cycle: NaiveDate,
    et: ExpiryType,
) -> Option<NaiveDate> {
    match et {
        ExpiryType::Weekly | ExpiryType::NextWeekly => Some(cycle),
        ExpiryType::Monthly | ExpiryType::NextMonthly => cal.current_monthly(cycle),
    }
}

/// The expiry a leg actually trades, given the cycle anchor `cycle`.
fn leg_traded_expiry(
    cal: &idata::ExpiryCalendar,
    cycle: NaiveDate,
    et: ExpiryType,
) -> Option<NaiveDate> {
    match et {
        ExpiryType::Weekly => Some(cycle),
        ExpiryType::Monthly => cal.current_monthly(cycle),
        ExpiryType::NextWeekly => cal.all().iter().copied().find(|e| *e > cycle),
        ExpiryType::NextMonthly => {
            let m = cal.current_monthly(cycle)?;
            cal.all()
                .iter()
                .copied()
                .find(|e| *e > m && cal.kind(*e) == Some(ExpiryKind::Monthly))
        }
    }
}

/// First (day, bar) in the holding window where the underlying spot breaches the
/// adjustment threshold from entry; `None` if never.
#[allow(clippy::too_many_arguments)]
fn compute_spot_cap(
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

/// Truncate any scheduled-time leg exits to the spot-adjustment bar.
/// Square-off COMPLETE (EOD gae.py:2793-2820): the first per-leg SL/target
/// exits the WHOLE trade that bar. Other legs (and any re-entries after the
/// trigger) are truncated to the trigger with a COMPLETE_* reason.
fn apply_square_off_complete(rows: &mut Vec<TradeLegRow>, store: &DataStore, strat: &Strategy) {
    // Earliest per-leg stop/target trigger.
    let mut cap: Option<(NaiveDate, u16, bool)> = None; // (day, bar, is_target)
    for r in rows.iter() {
        let is_tgt = matches!(r.exit_reason, ExitReason::Target);
        if matches!(r.exit_reason, ExitReason::StopLoss | ExitReason::TrailingStop | ExitReason::Target) {
            let b = r.exit_minute - idata::types::SESSION_START_MIN;
            let key = (r.exit_date, b);
            if cap.map(|(cd, cb, _)| key < (cd, cb)).unwrap_or(true) {
                cap = Some((r.exit_date, b, is_tgt));
            }
        }
    }
    let (cd, cb, is_tgt) = match cap {
        Some(c) => c,
        None => return,
    };
    let reason = if is_tgt { ExitReason::CompleteTarget } else { ExitReason::CompleteStopLoss };
    // Drop re-entries that begin after the trigger (the trade is over).
    rows.retain(|r| (r.entry_date, r.entry_minute - idata::types::SESSION_START_MIN) <= (cd, cb));
    // Truncate legs still open past the trigger to the trigger bar (market fill).
    for r in rows.iter_mut() {
        if r.exit_reason != ExitReason::Time {
            continue;
        }
        let r_bar = r.exit_minute - idata::types::SESSION_START_MIN;
        if (r.exit_date, r_bar) <= (cd, cb) {
            continue;
        }
        let exp = to_days(r.expiry);
        if let Some(snap) = store.day(cd) {
            if let Some(b) = snap.contract_bar(exp, r.strike_x100, r.opt, cb) {
                let raw = b.close as i64;
                r.raw_exit_x100 = raw;
                r.exit_x100 = apply_slippage(raw, r.side, false, strat.slippage_pct);
                r.net_pnl_x100 = match r.side {
                    PosSide::Sell => r.entry_x100 - r.exit_x100,
                    PosSide::Buy => r.exit_x100 - r.entry_x100,
                };
                r.exit_date = cd;
                r.exit_minute = idata::types::SESSION_START_MIN + cb;
                r.exit_spot_x100 = snap.spot_bar(cb).map(|s| s[3] as i64).unwrap_or(r.exit_spot_x100);
                r.exit_reason = reason;
                recompute_leg_mae_mfe(store, r);
            }
        }
    }
}

/// Recompute a leg's MAE/MFE over its CURRENT `[entry, exit]` window. Called after
/// a truncation pass (square-off complete / spot-adjust / filter-end) moves a
/// leg's exit earlier than the scheduled-expiry window it was first priced over.
/// Without this the leg keeps the `max_high`/`min_low` from the original long
/// window, whose extreme can sit AFTER the realised exit — inflating MAE/MFE.
/// Mirrors the scan in `scan_exit` + the `compute_mae_mfe` formula exactly
/// (entry bar excluded; new exit reason → SL adverse-cap correctly not applied).
fn recompute_leg_mae_mfe(store: &DataStore, r: &mut TradeLegRow) {
    let entry_bar = r.entry_minute - idata::types::SESSION_START_MIN;
    let exit_bar = r.exit_minute - idata::types::SESSION_START_MIN;
    let exp = to_days(r.expiry);
    let days = store.trading().days();
    let (i0, i1) = match (days.binary_search(&r.entry_date), days.binary_search(&r.exit_date)) {
        (Ok(a), Ok(b)) => (a, b),
        _ => return,
    };
    let (mut mh, mut ml) = (i64::MIN, i64::MAX);
    for (di, day) in days.iter().enumerate().take(i1 + 1).skip(i0) {
        let snap = match store.day(*day) {
            Some(s) => s,
            None => continue,
        };
        let start = if di == i0 { entry_bar + 1 } else { 0 };
        let end = if di == i1 { exit_bar } else { BARS_PER_DAY - 1 };
        for bar in start..=end {
            if let Some(c) = snap.contract_bar(exp, r.strike_x100, r.opt, bar) {
                mh = mh.max(c.high as i64);
                ml = ml.min(c.low as i64);
            }
        }
    }
    if mh == i64::MIN {
        mh = r.entry_x100;
        ml = r.entry_x100;
    }
    let (mae, mfe) =
        compute_mae_mfe(r.side, r.entry_x100, r.entry_spot_x100, mh, ml, r.exit_x100, r.exit_reason);
    r.mae_pct = mae;
    r.mfe_pct = mfe;
}

fn truncate_to_cap(rows: &mut [TradeLegRow], cap: (NaiveDate, u16), store: &DataStore, strat: &Strategy) {
    let (cd, cb) = cap;
    for r in rows.iter_mut() {
        if r.exit_reason != ExitReason::Time {
            continue; // an earlier stop already won
        }
        let r_bar = r.exit_minute - idata::types::SESSION_START_MIN;
        if (r.exit_date, r_bar) <= (cd, cb) {
            continue; // already exits at/before the cap
        }
        let exp = to_days(r.expiry);
        if let Some(snap) = store.day(cd) {
            if let Some(b) = snap.contract_bar(exp, r.strike_x100, r.opt, cb) {
                let raw = b.close as i64;
                r.raw_exit_x100 = raw;
                r.exit_x100 = apply_slippage(raw, r.side, false, strat.slippage_pct);
                r.net_pnl_x100 = match r.side {
                    PosSide::Sell => r.entry_x100 - r.exit_x100,
                    PosSide::Buy => r.exit_x100 - r.entry_x100,
                };
                r.exit_date = cd;
                r.exit_minute = idata::types::SESSION_START_MIN + cb;
                r.exit_spot_x100 = snap.spot_bar(cb).map(|s| s[3] as i64).unwrap_or(r.exit_spot_x100);
                r.exit_reason = ExitReason::SpotAdjust;
                recompute_leg_mae_mfe(store, r);
            }
        }
    }
}

/// Force every still-open (Time-exit) leg to square off on `day` — used when a
/// filter/segment window ends before the trade's natural expiry. Each leg exits
/// at its OWN scheduled exit minute on the segment's last trading day; legs that
/// already closed earlier (SL/target, or on/before `day`) are left untouched.
fn clamp_rows_to_filter_end(rows: &mut [TradeLegRow], day: NaiveDate, store: &DataStore, strat: &Strategy) {
    for r in rows.iter_mut() {
        if r.exit_reason != ExitReason::Time {
            continue; // an earlier stop already won
        }
        if r.exit_date <= day {
            continue; // already exits within the segment window
        }
        let cb = r.exit_minute - idata::types::SESSION_START_MIN;
        let exp = to_days(r.expiry);
        if let Some(snap) = store.day(day) {
            if let Some(b) = snap.contract_bar(exp, r.strike_x100, r.opt, cb) {
                let raw = b.close as i64;
                r.raw_exit_x100 = raw;
                r.exit_x100 = apply_slippage(raw, r.side, false, strat.slippage_pct);
                r.net_pnl_x100 = match r.side {
                    PosSide::Sell => r.entry_x100 - r.exit_x100,
                    PosSide::Buy => r.exit_x100 - r.entry_x100,
                };
                r.exit_date = day;
                r.exit_spot_x100 = snap.spot_bar(cb).map(|s| s[3] as i64).unwrap_or(r.exit_spot_x100);
                r.exit_reason = ExitReason::FilterEnd;
                recompute_leg_mae_mfe(store, r);
            }
        }
    }
}

/// Run a backtest over `[from, to]` (options-only; no aux stores).
pub fn run_backtest(
    store: &DataStore,
    strat: &Strategy,
    from: NaiveDate,
    to: NaiveDate,
) -> anyhow::Result<BacktestResult> {
    run_backtest_aux(store, strat, from, to, &AuxStores::none())
}

/// Run a backtest with auxiliary stores for futures / Midcap-100 legs.
pub fn run_backtest_aux(
    store: &DataStore,
    strat: &Strategy,
    from: NaiveDate,
    to: NaiveDate,
    aux: &AuxStores,
) -> anyhow::Result<BacktestResult> {
    anyhow::ensure!(!strat.legs.is_empty(), "strategy has no legs");
    let trading = store.trading();
    let mut result = BacktestResult::default();
    let mut trade_id: u32 = 0;

    let cycles = cycle_expiries(store, &strat.legs[0]);
    let cal = store.expiries();
    // Data coverage bounds: a schedule outside available days would be clamped by
    // `trading_day_before`, fabricating bogus same-day trades. Skip those.
    let first_day = *trading.days().first().unwrap();
    let last_day = *trading.days().last().unwrap();

    // Fixed-entry mode: explicit dates override the DTE schedule — enter ONE
    // trade on each listed date (the uploaded CSV is a list of entry dates).
    let fixed_dates: Option<Vec<NaiveDate>> = strat.filter.as_ref().and_then(|f| {
        if f.allow_dates.is_empty() {
            None
        } else {
            let mut v = f.allow_dates.clone();
            v.sort();
            v.dedup();
            Some(v)
        }
    });

    // Rollover fixed-strike cache (per leg), persists across the run's trades.
    let mut fixed_strikes: Vec<Option<i64>> = vec![None; strat.legs.len()];

    // Fixed-entry date-RANGE segments (EOD chain): take ALL trades inside each
    // segment — enter on the segment's first trading day, then chain a same-day
    // re-entry on every exit day until the window ends. The trade open at the
    // segment boundary is squared off on the last trading day (FilterEnd); there
    // is no re-entry once the filter window ends.
    let segments: Vec<(NaiveDate, NaiveDate)> =
        strat.filter.as_ref().map(|f| f.segments.clone()).unwrap_or_default();
    if !segments.is_empty() {
        let days = trading.days();
        let l0 = &strat.legs[0];
        for (seg_start, seg_end) in segments {
            let lo = seg_start.max(from).max(first_day);
            let hi = seg_end.min(to).min(last_day);
            if lo > hi {
                continue;
            }
            let last_in_seg = {
                let p = days.partition_point(|d| *d <= hi);
                if p == 0 {
                    continue;
                }
                days[p - 1]
            };
            let mut ci = days.partition_point(|d| *d < lo);
            let mut guard = 0;
            let mut prev_cycle: Option<NaiveDate> = None;
            let mut prev_exit: Option<(NaiveDate, u16)> = None;
            while ci < days.len() && guard < 5000 {
                guard += 1;
                let current_entry = days[ci];
                if current_entry > last_in_seg {
                    break;
                }
                if let Some(f) = &strat.filter {
                    if !f.allows(current_entry) {
                        ci += 1;
                        continue;
                    }
                }
                // Pick the cycle = nearest expiry on/after the entry day. On a re-entry
                // that lands ON the just-traded expiry day, roll to the NEXT expiry
                // instead of re-trading the expiring contract (algotest patch model:
                // "exit on 6, re-enter on 6 INTO the next expiry").
                let cycle = {
                    let cand = cal.all().iter().copied().filter(|e| *e >= current_entry).min();
                    match (cand, prev_cycle) {
                        (Some(c), Some(pc)) if c <= pc => {
                            match cal.all().iter().copied().filter(|e| *e > pc).min() {
                                Some(c2) => c2,
                                None => break,
                            }
                        }
                        (Some(c), _) => c,
                        (None, _) => break,
                    }
                };
                let lead = match leg_traded_expiry(cal, cycle, l0.expiry) {
                    Some(e) => e,
                    None => break,
                };
                if lead > last_day {
                    break;
                }
                // A chained re-entry landing on the prior exit day opens at the
                // prior exit minute (same-minute roll), not the configured entry bar.
                let bar_override = match prev_exit {
                    Some((pd, pb)) if pd == current_entry => Some(pb),
                    _ => None,
                };
                trade_id += 1;
                let mut rows = match price_trade(store, strat, aux, cycle, trade_id, Some(current_entry), bar_override, &mut fixed_strikes) {
                    Some(r) => r,
                    None => {
                        // On a data gap (no tradeable entry/expiry here), advance one
                        // trading day and keep scanning — so the segment still shows
                        // trades wherever data IS available, not stopping at the gap.
                        trade_id -= 1;
                        result.skipped += 1;
                        ci += 1;
                        continue;
                    }
                };
                prev_cycle = Some(cycle);
                if let Some((d, m)) = rows.iter().map(|r| (r.exit_date, r.exit_minute)).max() {
                    prev_exit = Some((d, m - idata::types::SESSION_START_MIN));
                }
                // leg[0]'s natural (DTE-scheduled) exit day drives the re-entry chain.
                let exit_day = match trading.trading_day_before(lead, l0.exit.days_before_expiry) {
                    Some(d) => d,
                    None => {
                        result.rows.append(&mut rows);
                        break;
                    }
                };
                // If the trade would run PAST the segment/filter window, square it off
                // on the segment's last trading day ("exit when filter ends") and stop
                // — no re-entry after the filter ends.
                if exit_day > last_in_seg {
                    clamp_rows_to_filter_end(&mut rows, last_in_seg, store, strat);
                    result.rows.append(&mut rows);
                    break;
                }
                result.rows.append(&mut rows);
                // Same-day re-entry chain on leg[0]'s exit day (entirely within window).
                let ni = days.partition_point(|d| *d < exit_day);
                ci = if ni <= ci { ci + 1 } else { ni }; // avoid same-day infinite loop
            }
        }
        return Ok(result);
    }

    if let Some(dates) = fixed_dates {
        for d in dates {
            if d < from || d > to || d < first_day || d > last_day {
                continue;
            }
            // Weekday / block-date filters still apply on the chosen entry day.
            if let Some(f) = &strat.filter {
                if !f.allows(d) {
                    continue;
                }
            }
            // Cycle = nearest weekly expiry on/after the entry date.
            let cycle = match cal.all().iter().copied().filter(|e| *e >= d).min() {
                Some(c) => c,
                None => continue,
            };
            let lead_expiry = match leg_traded_expiry(cal, cycle, strat.legs[0].expiry) {
                Some(e) => e,
                None => continue,
            };
            if lead_expiry > last_day {
                continue;
            }
            trade_id += 1;
            match price_trade(store, strat, aux, cycle, trade_id, Some(d), None, &mut fixed_strikes) {
                Some(mut rows) => result.rows.append(&mut rows),
                None => {
                    trade_id -= 1;
                    result.skipped += 1;
                }
            }
        }
        return Ok(result);
    }

    // Re-entry rollover: hold the NEXT expiry's contract and roll continuously
    // across consecutive expiries. For each pair (E_k, E_k+1): enter `entry DTE`
    // before E_k, trade/exit `exit DTE` before E_k+1 (contract = E_k+1). The
    // boundary (scheduled) exit is relabelled ROLLOVER; spot-adjust re-entries
    // and per-leg re-entries run inside each cycle as usual.
    if strat.rollover_reentry {
        let l0 = &strat.legs[0];
        let roll_cycles = cycle_expiries(store, l0);
        let mut prev_exit: Option<(NaiveDate, u16)> = None;
        for w in roll_cycles.windows(2) {
            let (e_k, e_next) = (w[0], w[1]);
            if e_next > last_day {
                continue;
            }
            let entry_day = match trading.trading_day_before(e_k, l0.entry.days_before_expiry) {
                Some(d) => d,
                None => continue,
            };
            if entry_day < from || entry_day > to || entry_day < first_day {
                continue;
            }
            // Weekday / block-date filter still gates the entry day.
            if let Some(f) = &strat.filter {
                if !f.allows(entry_day) {
                    continue;
                }
            }
            // On a continuous roll, the new contract opens at the prior cycle's
            // exit minute when they fall on the same trading day.
            let bar_override = match prev_exit {
                Some((pd, pb)) if pd == entry_day => Some(pb),
                _ => None,
            };
            trade_id += 1;
            // Cycle anchor = the next expiry → traded contract & exit anchor to it;
            // entry_override forces entry onto E_k.
            match price_trade(store, strat, aux, e_next, trade_id, Some(entry_day), bar_override, &mut fixed_strikes) {
                Some(mut rows) => {
                    for r in rows.iter_mut() {
                        if r.exit_reason == ExitReason::Time {
                            r.exit_reason = ExitReason::Rollover; // scheduled exit = roll boundary
                        }
                    }
                    if let Some((d, m)) = rows.iter().map(|r| (r.exit_date, r.exit_minute)).max() {
                        prev_exit = Some((d, m - idata::types::SESSION_START_MIN));
                    }
                    result.rows.append(&mut rows);
                }
                None => {
                    trade_id -= 1;
                    result.skipped += 1;
                }
            }
        }
        return Ok(result);
    }

    // Normal DTE-scheduled mode.
    // Track the previous trade's exit (day, bar) so a re-entry scheduled on the
    // SAME day as the prior exit opens at the EXIT minute, not the configured
    // entry minute (user: "the time trade exited same time it should re enter").
    let mut prev_exit: Option<(NaiveDate, u16)> = None;
    for cycle in cycles {
        // leg[0]'s actually-traded expiry gates the trade window + coverage.
        let lead_expiry = match leg_traded_expiry(cal, cycle, strat.legs[0].expiry) {
            Some(e) => e,
            None => continue,
        };
        if lead_expiry > last_day {
            continue; // settlement window not in the data
        }
        let anchor =
            match trading.trading_day_before(lead_expiry, strat.legs[0].entry.days_before_expiry) {
                Some(d) => d,
                None => continue,
            };
        if anchor < from || anchor > to || anchor < first_day {
            continue;
        }
        // Entry filter (weekday / block-date gate on the scheduled entry day).
        if let Some(f) = &strat.filter {
            if !f.allows(anchor) {
                continue;
            }
        }

        // When this trade's scheduled entry day equals the previous trade's exit
        // day, force its entry bar to the previous exit bar (same-minute roll).
        let bar_override = match prev_exit {
            Some((pd, pb)) if pd == anchor => Some(pb),
            _ => None,
        };

        trade_id += 1;
        match price_trade(store, strat, aux, cycle, trade_id, None, bar_override, &mut fixed_strikes) {
            Some(mut rows) => {
                // Trade is flat only once every leg has exited: take the latest exit.
                if let Some((d, m)) = rows
                    .iter()
                    .map(|r| (r.exit_date, r.exit_minute))
                    .max()
                {
                    prev_exit = Some((d, m - idata::types::SESSION_START_MIN));
                }
                result.rows.append(&mut rows);
            }
            None => {
                trade_id -= 1;
                result.skipped += 1;
            }
        }
    }

    Ok(result)
}

/// Price a whole trade for one cycle: spot-adjustment cap + per-leg (or
/// overall-stop) pricing. `entry_override` forces the entry day (fixed entry).
fn price_trade(
    store: &DataStore,
    strat: &Strategy,
    aux: &AuxStores,
    cycle: NaiveDate,
    trade_id: u32,
    entry_override: Option<NaiveDate>,
    entry_bar_override: Option<u16>,
    fixed_strikes: &mut [Option<i64>],
) -> Option<Vec<TradeLegRow>> {
    let cal = store.expiries();
    let trading = store.trading();

    // Spot-adjustment cap (whole-trade exit on underlying breach), from leg[0].
    // When a Midcap overlay store is present, the EARLIEST of the NIFTY breach
    // and the Midcap breach wins (EOD engine_rust.py:2622-2634).
    let spot_cap = strat.spot_adjust.as_ref().and_then(|adj| {
        let l0 = &strat.legs[0];
        let exp0 = leg_traded_expiry(cal, cycle, l0.expiry)?;
        let ed = match entry_override {
            Some(d) => d,
            None => trading.trading_day_before(exp0, l0.entry.days_before_expiry)?,
        };
        let xd = trading.trading_day_before(exp0, l0.exit.days_before_expiry)?;
        let eb = entry_bar_override.unwrap_or(l0.entry.bar()?);
        let xb = l0.exit.bar()?;
        let espot = store.day(ed)?.spot_bar(eb)?[3] as i64;
        let nifty_cap = compute_spot_cap(store, espot, ed, eb, xd, xb, adj);
        let midcap_cap = aux.midcap100.as_ref().and_then(|ms| {
            let mspot = ms.day(ed)?.spot_bar(eb)?[3] as i64;
            compute_spot_cap(ms, mspot, ed, eb, xd, xb, adj)
        });
        match (nifty_cap, midcap_cap) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    });

    match &strat.overall {
        Some(ov) => price_trade_overall(store, strat, ov, cycle, trade_id, entry_override, entry_bar_override),
        None => {
            let mut rows = Vec::with_capacity(strat.legs.len());
            for (li, leg) in strat.legs.iter().enumerate() {
                let id = li as u32 + 1;
                let priced = match leg.segment {
                    Segment::Options => price_leg(store, strat, leg, id, trade_id, cycle, entry_override, entry_bar_override, fixed_strikes),
                    Segment::Futures => aux
                        .futures
                        .as_ref()
                        .and_then(|fs| price_underlying_leg(store, fs, strat, leg, id, trade_id, cycle, entry_override, entry_bar_override))
                        .map(|r| vec![r]),
                    Segment::Midcap100 => aux
                        .midcap100
                        .as_ref()
                        .and_then(|ms| price_underlying_leg(store, ms, strat, leg, id, trade_id, cycle, entry_override, entry_bar_override))
                        .map(|r| vec![r]),
                };
                match priced {
                    Some(mut rs) => rows.append(&mut rs),
                    None => return None,
                }
            }
            // Square-off COMPLETE: first leg SL/target closes the whole trade.
            if strat.square_off == crate::strategy::SquareOff::Complete {
                apply_square_off_complete(&mut rows, store, strat);
            }
            if let Some(c) = spot_cap {
                truncate_to_cap(&mut rows, c, store, strat);
                // Spot-adjustment re-entry: re-enter fresh same-bar, keep the
                // original scheduled exit, cascade within the cycle. The depth cap
                // is configurable (`max_reentries`; None = unlimited), with a hard
                // 5000 safety guard. The counter is per-cycle (it resets every
                // rollover, since each rolled trade calls price_trade afresh).
                if let Some(adj) = &strat.spot_adjust {
                    if adj.reentry {
                        let max_re = adj.max_reentries.unwrap_or(u32::MAX).min(5000);
                        let l0 = &strat.legs[0];
                        // Scheduled boundary of leg[0] — the re-entry chain must carry
                        // the position through to here (then ROLLOVER / TIME).
                        let boundary = (|| {
                            let exp0 = rolled_expiry(store, strat, l0, leg_traded_expiry(cal, cycle, l0.expiry)?).0;
                            let xd = trading.trading_day_before(exp0, l0.exit.days_before_expiry)?;
                            let xb = l0.exit.bar()?;
                            Some((xd, xb))
                        })();
                        let mut seg_start = next_minute(store, c.0, c.1);
                        let mut depth = 0;
                        let mut guard = 0u32;
                        while let Some((sd, sb)) = seg_start {
                            guard += 1;
                            if depth >= max_re || guard > 6000 {
                                break;
                            }
                            // Past the scheduled boundary → nothing left to re-enter.
                            if let Some((bd, bb)) = boundary {
                                if (sd, sb) > (bd, bb) {
                                    break;
                                }
                            }
                            let mut seg = match price_legs_segment(store, strat, cycle, trade_id, sd, sb) {
                                Some(mut s) if !s.is_empty() => {
                                    // Tag this re-entry as its own NAV-node segment.
                                    let seg_idx = depth + 1;
                                    for r in s.iter_mut() {
                                        r.segment = seg_idx;
                                    }
                                    s
                                }
                                // Data gap at this minute (no priceable contract): skip to
                                // the next available minute and retry, so the position is
                                // carried to the boundary instead of leaving a hole. A
                                // gap-skip is NOT counted as a re-entry.
                                _ => {
                                    seg_start = next_minute(store, sd, sb);
                                    continue;
                                }
                            };
                            depth += 1;
                            // Breach within this segment from leg[0]'s entry spot at (sd,sb).
                            let cap2 = (|| {
                                let exp0 = rolled_expiry(store, strat, l0, leg_traded_expiry(cal, cycle, l0.expiry)?).0;
                                let xd = trading.trading_day_before(exp0, l0.exit.days_before_expiry)?;
                                let xb = l0.exit.bar()?;
                                let espot = store.day(sd)?.spot_bar(sb)?[3] as i64;
                                compute_spot_cap(store, espot, sd, sb, xd, xb, adj)
                            })();
                            match cap2 {
                                Some(c2) => {
                                    truncate_to_cap(&mut seg, c2, store, strat);
                                    rows.append(&mut seg);
                                    seg_start = next_minute(store, c2.0, c2.1);
                                }
                                None => {
                                    rows.append(&mut seg);
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            Some(rows)
        }
    }
}

/// Price every options leg once (single shot, fresh strike) from a forced entry
/// `(ed, eb)` to its scheduled exit — used for spot-adjustment re-entry segments.
/// Returns `None` if any leg can't be priced (e.g. non-options leg).
fn price_legs_segment(
    store: &DataStore,
    strat: &Strategy,
    cycle: NaiveDate,
    trade_id: u32,
    ed: NaiveDate,
    eb: u16,
) -> Option<Vec<TradeLegRow>> {
    let cal = store.expiries();
    let trading = store.trading();
    let mut rows = Vec::with_capacity(strat.legs.len());
    for (li, leg) in strat.legs.iter().enumerate() {
        if leg.segment != Segment::Options {
            return None; // cascade re-entry is options-only
        }
        let (expiry, rc) = rolled_expiry(store, strat, leg, leg_traded_expiry(cal, cycle, leg.expiry)?);
        let exit_day = trading.trading_day_before(expiry, leg.exit.days_before_expiry)?;
        let exit_bar = leg.exit.bar()?;
        if (exit_day, exit_bar) < (ed, eb) {
            return None;
        }
        let row = price_one(store, strat, leg, li as u32 + 1, trade_id, expiry, ed, eb, exit_day, exit_bar, None, rc)?;
        rows.push(row);
    }
    Some(rows)
}

/// Nearest expiry of the leg's type on/after `day` (intraday every-day mode).
fn intraday_expiry(cal: &idata::ExpiryCalendar, day: NaiveDate, et: ExpiryType) -> Option<NaiveDate> {
    match et {
        ExpiryType::Weekly => cal.current_weekly(day),
        ExpiryType::NextWeekly => cal.nth_weekly(day, 1),
        ExpiryType::Monthly => cal.current_monthly(day),
        ExpiryType::NextMonthly => cal.nth_monthly(day, 1),
    }
}

/// Price one options leg for a single intraday day (entry & exit same day),
/// including same-day re-entry after stop/target.
fn price_intraday_leg(
    store: &DataStore,
    strat: &Strategy,
    leg: &Leg,
    leg_id: u32,
    trade_id: u32,
    expiry: NaiveDate,
    day: NaiveDate,
) -> Option<Vec<TradeLegRow>> {
    let exit_bar = leg.exit.bar()?;
    let mut entry_bar = leg.entry.bar()?;
    if entry_bar >= exit_bar {
        return None;
    }
    let max_re = leg.re_entry.map(|r| r.max).unwrap_or(0);
    let fresh = leg.re_entry.map(|r| r.fresh).unwrap_or(true);
    let mut forced: Option<i64> = None;
    let mut used = 0u32;
    let mut rows = Vec::new();
    loop {
        let row = price_one(
            store, strat, leg, leg_id, trade_id, expiry, day, entry_bar, day, exit_bar,
            if fresh { None } else { forced }, 0,
        )?;
        forced = Some(row.strike_x100);
        let reason = row.exit_reason;
        let ex_bar = row.exit_minute - idata::types::SESSION_START_MIN;
        rows.push(row);
        let is_stop = matches!(
            reason,
            ExitReason::StopLoss | ExitReason::Target | ExitReason::TrailingStop
        );
        if used < max_re && is_stop && ex_bar + 1 <= exit_bar {
            entry_bar = ex_bar + 1;
            used += 1;
            continue;
        }
        break;
    }
    Some(rows)
}

/// Intraday every-day backtest: each trading day in `[from, to]` is one trade,
/// entering at the leg entry time and squaring off at the exit time, on the
/// nearest expiry of each leg's type. Options legs only (the intraday contract).
pub fn run_intraday(
    store: &DataStore,
    strat: &Strategy,
    from: NaiveDate,
    to: NaiveDate,
) -> anyhow::Result<BacktestResult> {
    anyhow::ensure!(!strat.legs.is_empty(), "strategy has no legs");
    let cal = store.expiries();
    let mut result = BacktestResult::default();
    let mut trade_id = 0u32;

    let days: Vec<NaiveDate> = store
        .trading()
        .days()
        .iter()
        .copied()
        .filter(|d| *d >= from && *d <= to)
        .collect();

    for day in days {
        trade_id += 1;
        let mut rows = Vec::new();
        let mut ok = true;
        for (li, leg) in strat.legs.iter().enumerate() {
            if leg.segment != Segment::Options {
                continue; // intraday contract is options-only
            }
            let expiry = match intraday_expiry(cal, day, leg.expiry) {
                Some(e) => e,
                None => {
                    ok = false;
                    break;
                }
            };
            match price_intraday_leg(store, strat, leg, li as u32 + 1, trade_id, expiry, day) {
                Some(mut rs) => rows.append(&mut rs),
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && !rows.is_empty() {
            result.rows.append(&mut rows);
        } else {
            trade_id -= 1;
            result.skipped += 1;
        }
    }
    Ok(result)
}

/// Walk from `strike` toward the ATM strike until a contract with a bar at this
/// minute exists (zero-contracts/illiquid shift). Returns the tradeable strike
/// and its entry close, or `None` if nothing tradeable up to ATM.
fn shift_to_tradeable(
    snap: &SnapshotReader,
    exp_days: i32,
    bar: u16,
    opt: OptType,
    strike: i64,
    spot_x100: i64,
) -> Option<(i64, i64)> {
    let strikes = snap.strikes_for(exp_days);
    let si = strikes.iter().position(|s| *s == strike)?;
    let ai = nearest_idx(strikes, spot_x100)?;
    let step: i32 = if si <= ai { 1 } else { -1 };
    let mut i = si as i32;
    loop {
        let s = strikes[i as usize];
        if let Some(b) = snap.contract_bar(exp_days, s, opt, bar) {
            return Some((s, b.close as i64));
        }
        if i == ai as i32 {
            return None;
        }
        i += step;
    }
}

/// Next trading minute after `(day, bar)` — rolls to the next day's first bar.
fn next_minute(store: &DataStore, day: NaiveDate, bar: u16) -> Option<(NaiveDate, u16)> {
    if (bar as usize) + 1 < BARS_PER_DAY as usize {
        Some((day, bar + 1))
    } else {
        let days = store.trading().days();
        let i = days.binary_search(&day).ok()?;
        days.get(i + 1).map(|d| (*d, 0))
    }
}

/// Price a leg, including re-entries after stop/target exits. Returns one row
/// per (re)entry; analytics sum them into the trade.
fn price_leg(
    store: &DataStore,
    strat: &Strategy,
    leg: &Leg,
    leg_id: u32,
    trade_id: u32,
    cycle: NaiveDate,
    entry_override: Option<NaiveDate>,
    entry_bar_override: Option<u16>,
    fixed_strikes: &mut [Option<i64>],
) -> Option<Vec<TradeLegRow>> {
    let trading = store.trading();
    let (expiry, roll_count) = rolled_expiry(store, strat, leg, leg_traded_expiry(store.expiries(), cycle, leg.expiry)?);
    let exit_day = trading.trading_day_before(expiry, leg.exit.days_before_expiry)?;
    let exit_bar = leg.exit.bar()?;
    // Entry anchors to the CURRENT expiry (next-type legs); exit to the traded expiry.
    let entry_anchor = entry_anchor_expiry(store.expiries(), cycle, leg.expiry)?;
    // Fixed-entry overrides the DTE-derived entry day with an explicit date.
    let mut entry_day = match entry_override {
        Some(d) => d,
        None => trading.trading_day_before(entry_anchor, leg.entry.days_before_expiry)?,
    };
    // Rolled re-entry opens at the prior trade's exit minute when supplied; the
    // leg-internal re-entry loop overwrites this for SL/target re-entries.
    let mut entry_bar = match entry_bar_override {
        Some(b) => b,
        None => leg.entry.bar()?,
    };
    if exit_day < entry_day {
        return None;
    }

    // Re-entry config: separate SL vs target budgets + modes (EOD).
    let re = leg.re_entry;
    let sl_re = re.and_then(|r| r.on_sl());
    let tgt_re = re.and_then(|r| r.on_target());
    let fresh = re.map(|r| r.fresh).unwrap_or(true);
    let mut sl_used = 0u32;
    let mut tgt_used = 0u32;
    // Rollover fixed-strike: reuse the cached first-trade strike on rolled trades.
    let idx = (leg_id - 1) as usize;
    let roll_fixed = strat.rollover_strike_mode == crate::strategy::RollStrike::Fixed;
    let cached_fixed = if roll_fixed { fixed_strikes.get(idx).copied().flatten() } else { None };
    let mut forced_strike: Option<i64> = cached_fixed;
    let mut first = true;
    let mut cur_side = leg.side;
    let mut cur_opt = leg.opt_type;
    let mut cur_strike = leg.strike;
    let mut rows = Vec::new();

    loop {
        let mut cleg = *leg;
        cleg.side = cur_side;
        cleg.opt_type = cur_opt;
        cleg.strike = cur_strike;
        // First entry: use the rollover-fixed strike if cached; re-entries follow
        // the re-entry fresh/fixed flag.
        let use_forced = if first { forced_strike } else if fresh { None } else { forced_strike };
        let row = price_one(
            store, strat, &cleg, leg_id, trade_id, expiry, entry_day, entry_bar, exit_day, exit_bar,
            use_forced, roll_count,
        )?;
        if first && roll_fixed && cached_fixed.is_none() {
            if let Some(slot) = fixed_strikes.get_mut(idx) {
                *slot = Some(row.strike_x100);
            }
        }
        first = false;
        forced_strike = Some(row.strike_x100);
        let reason = row.exit_reason;
        let ex_day = row.exit_date;
        let ex_bar = row.exit_minute - idata::types::SESSION_START_MIN;
        let exit_level = row.raw_exit_x100;
        let row_strike = row.strike_x100;
        let row_opt = cleg.opt_type;
        rows.push(row);

        // Choose re-entry budget/mode by exit reason (SL/trail → SL budget; target → target budget).
        let is_sl = matches!(reason, ExitReason::StopLoss | ExitReason::TrailingStop);
        let is_tgt = matches!(reason, ExitReason::Target);
        let pick = if is_sl {
            match sl_re {
                Some((cnt, m)) if sl_used < cnt => {
                    sl_used += 1;
                    Some(m)
                }
                _ => None,
            }
        } else if is_tgt {
            match tgt_re {
                Some((cnt, m)) if tgt_used < cnt => {
                    tgt_used += 1;
                    Some(m)
                }
                _ => None,
            }
        } else {
            None
        };
        let mode = match pick {
            Some(m) => m,
            None => break,
        };

        // Re-entry bar: ASAP/LAZY next bar; MOMENTUM waits for price to re-cross the exit level.
        let next = if mode.is_momentum() {
            momentum_reentry(store, to_days(expiry), row_strike, row_opt, exit_level, ex_day, ex_bar, exit_day, exit_bar)
        } else {
            next_minute(store, ex_day, ex_bar)
        };
        match next {
            Some((nd, nb)) if (nd, nb) <= (exit_day, exit_bar) => {
                entry_day = nd;
                entry_bar = nb;
                if mode == crate::strategy::ReMode::Lazy {
                    // LAZY: enter the configured lazy leg (opt/side/strike overrides).
                    cur_opt = re.and_then(|r| r.lazy_opt).unwrap_or(leg.opt_type);
                    cur_side = re.and_then(|r| r.lazy_side).unwrap_or(leg.side);
                    cur_strike = re.and_then(|r| r.lazy_strike).unwrap_or(leg.strike);
                } else {
                    cur_side = if mode.is_reverse() { opposite_side(cur_side) } else { leg.side };
                    cur_opt = leg.opt_type;
                    cur_strike = leg.strike;
                }
            }
            _ => break,
        }
    }
    Some(rows)
}

fn opposite_side(s: PosSide) -> PosSide {
    match s {
        PosSide::Buy => PosSide::Sell,
        PosSide::Sell => PosSide::Buy,
    }
}

/// Momentum re-entry: scan bars after the exit for the first where the option
/// price re-crosses the exit level (same direction as the breach), within the
/// holding window. Returns that (day, bar), or `None`.
#[allow(clippy::too_many_arguments)]
fn momentum_reentry(
    store: &DataStore,
    exp_days: i32,
    strike_x100: i64,
    opt: OptType,
    level_x100: i64,
    from_day: NaiveDate,
    from_bar: u16,
    to_day: NaiveDate,
    to_bar: u16,
) -> Option<(NaiveDate, u16)> {
    let (sd, sb) = next_minute(store, from_day, from_bar)?;
    let days = store.trading().days();
    let i0 = days.binary_search(&sd).ok()?;
    let i1 = days.binary_search(&to_day).ok()?;
    for (di, day) in days.iter().enumerate().take(i1 + 1).skip(i0) {
        let snap = match store.day(*day) {
            Some(s) => s,
            None => continue,
        };
        let start = if di == i0 { sb } else { 0 };
        let end = if *day == to_day { to_bar } else { BARS_PER_DAY - 1 };
        for bar in start..=end {
            if let Some(b) = snap.contract_bar(exp_days, strike_x100, opt, bar) {
                // Re-cross when the bar's high reaches up to the level or low reaches down to it.
                if (b.high as i64) >= level_x100 && (b.low as i64) <= level_x100 {
                    return Some((*day, bar));
                }
            }
        }
    }
    None
}

/// Price one (re)entry of a leg between `entry_day/bar` and the scheduled
/// `exit_day/bar`. `forced_strike` reuses a fixed strike (None = resolve fresh).
#[allow(clippy::too_many_arguments)]
fn price_one(
    store: &DataStore,
    strat: &Strategy,
    leg: &Leg,
    leg_id: u32,
    trade_id: u32,
    expiry: NaiveDate,
    entry_day: NaiveDate,
    entry_bar: u16,
    exit_day: NaiveDate,
    exit_bar: u16,
    forced_strike: Option<i64>,
    roll_count: u32,
) -> Option<TradeLegRow> {
    let entry_snap = store.day(entry_day)?;
    let exp_days = to_days(expiry);
    let entry_spot = entry_snap.spot_bar(entry_bar)?[3] as i64;

    let want_strike = match forced_strike {
        Some(s) => s,
        None => resolve_strike(entry_snap.as_ref(), exp_days, entry_bar, entry_spot, leg.opt_type, leg.strike, (leg.strike_gap * 100.0).round() as i64, leg.strike_buffer)?,
    };
    // Zero-contracts shift toward ATM if the chosen strike isn't tradeable.
    let (strike, raw_entry) =
        shift_to_tradeable(entry_snap.as_ref(), exp_days, entry_bar, leg.opt_type, want_strike, entry_spot)?;
    let entry_px = apply_slippage(raw_entry, leg.side, true, strat.slippage_pct);

    let scheduled_close = store
        .day(exit_day)
        .and_then(|s| s.contract_bar(exp_days, strike, leg.opt_type, exit_bar))
        .map(|b| b.close as i64);

    let outcome = scan_exit(
        store, exp_days, strike, leg.opt_type, leg.side, entry_px, entry_spot, entry_day, entry_bar,
        exit_day, exit_bar, &leg.stop, scheduled_close,
    )?;

    let exit_px = apply_slippage(outcome.raw_px_x100, leg.side, false, strat.slippage_pct);
    let net = match leg.side {
        PosSide::Sell => entry_px - exit_px,
        PosSide::Buy => exit_px - entry_px,
    };
    let exit_spot = store
        .day(outcome.day)
        .and_then(|s| s.spot_bar(outcome.bar))
        .map(|s| s[3] as i64)
        .unwrap_or(0);
    let (mae_pct, mfe_pct) = compute_mae_mfe(
        leg.side, entry_px, entry_spot, outcome.max_high, outcome.min_low, exit_px, outcome.reason,
    );

    Some(TradeLegRow {
        trade_id,
        leg_id,
        entry_date: entry_day,
        exit_date: outcome.day,
        expiry,
        opt: leg.opt_type,
        side: leg.side,
        strike_x100: strike,
        qty: leg.lots as i64 * strat.lot_size,
        entry_minute: idata::types::SESSION_START_MIN + entry_bar,
        exit_minute: idata::types::SESSION_START_MIN + outcome.bar,
        entry_spot_x100: entry_spot,
        exit_spot_x100: exit_spot,
        raw_entry_x100: raw_entry,
        raw_exit_x100: outcome.raw_px_x100,
        entry_x100: entry_px,
        exit_x100: exit_px,
        net_pnl_x100: net,
        mae_pct,
        mfe_pct,
        exit_reason: outcome.reason,
        roll_count,
        segment: 0,
    })
}

/// MAE/MFE as percent of entry spot, EOD convention. The adverse extreme is
/// capped at the stop fill for SL exits (SELL high→exit, BUY low→exit).
fn compute_mae_mfe(
    side: PosSide,
    entry_x100: i64,
    spot_x100: i64,
    max_high: i64,
    min_low: i64,
    exit_x100: i64,
    reason: ExitReason,
) -> (f64, f64) {
    if spot_x100 == 0 {
        return (0.0, 0.0);
    }
    let mut high = max_high;
    let mut low = min_low;
    if reason == ExitReason::StopLoss {
        match side {
            PosSide::Sell => high = high.min(exit_x100),
            PosSide::Buy => low = low.max(exit_x100),
        }
    }
    let spot = spot_x100 as f64;
    let entry = entry_x100 as f64;
    let (mae, mfe) = match side {
        PosSide::Sell => ((entry - high as f64) / spot, (entry - low as f64) / spot),
        PosSide::Buy => ((low as f64 - entry) / spot, (high as f64 - entry) / spot),
    };
    (mae * 100.0, mfe * 100.0)
}

/// MAE/MFE for an underlying leg over its series window (÷ entry price).
fn underlying_mae_mfe(
    series: &DataStore,
    side: PosSide,
    entry_x100: i64,
    entry_day: NaiveDate,
    entry_bar: u16,
    exit_day: NaiveDate,
    exit_bar: u16,
) -> (f64, f64) {
    let (mut mh, mut ml) = (i64::MIN, i64::MAX);
    let days = series.trading().days();
    if let (Ok(i0), Ok(i1)) = (days.binary_search(&entry_day), days.binary_search(&exit_day)) {
        for (di, day) in days.iter().enumerate().take(i1 + 1).skip(i0) {
            let snap = match series.day(*day) {
                Some(s) => s,
                None => continue,
            };
            let start = if di == i0 { entry_bar + 1 } else { 0 };
            let end = if di == i1 { exit_bar } else { BARS_PER_DAY - 1 };
            for bar in start..=end {
                if let Some(s) = snap.spot_bar(bar) {
                    mh = mh.max(s[1] as i64);
                    ml = ml.min(s[2] as i64);
                }
            }
        }
    }
    if mh == i64::MIN {
        mh = entry_x100;
        ml = entry_x100;
    }
    let e = entry_x100 as f64;
    if e == 0.0 {
        return (0.0, 0.0);
    }
    match side {
        PosSide::Sell => ((e - mh as f64) / e * 100.0, (e - ml as f64) / e * 100.0),
        PosSide::Buy => ((ml as f64 - e) / e * 100.0, (mh as f64 - e) / e * 100.0),
    }
}

/// Price a futures / Midcap-100 underlying leg from a per-minute series store.
fn price_underlying_leg(
    main: &DataStore,
    series: &DataStore,
    strat: &Strategy,
    leg: &Leg,
    leg_id: u32,
    trade_id: u32,
    cycle: NaiveDate,
    entry_override: Option<NaiveDate>,
    entry_bar_override: Option<u16>,
) -> Option<TradeLegRow> {
    let expiry = leg_traded_expiry(main.expiries(), cycle, leg.expiry)?;
    let entry_anchor = entry_anchor_expiry(main.expiries(), cycle, leg.expiry)?;
    let entry_day = match entry_override {
        Some(d) => d,
        None => main.trading().trading_day_before(entry_anchor, leg.entry.days_before_expiry)?,
    };
    let exit_day = main.trading().trading_day_before(expiry, leg.exit.days_before_expiry)?;
    if exit_day < entry_day {
        return None;
    }
    let entry_bar = entry_bar_override.unwrap_or(leg.entry.bar()?);
    let exit_bar = leg.exit.bar()?;
    let raw_entry = series.day(entry_day)?.spot_bar(entry_bar)?[3] as i64;
    let raw_exit = series.day(exit_day)?.spot_bar(exit_bar)?[3] as i64;
    let entry_px = apply_slippage(raw_entry, leg.side, true, strat.slippage_pct);
    let exit_px = apply_slippage(raw_exit, leg.side, false, strat.slippage_pct);
    let mut net = match leg.side {
        PosSide::Sell => entry_px - exit_px,
        PosSide::Buy => exit_px - entry_px,
    };
    if leg.ul_hypothetical {
        let csign = if leg.side == PosSide::Sell { 1.0 } else { -1.0 };
        let days = (exit_day - entry_day).num_days() as f64;
        let roll = leg.ul_cost / 100.0 * days / 30.0;
        net += (csign * roll * entry_px as f64).round() as i64;
    }
    let (mae_pct, mfe_pct) =
        underlying_mae_mfe(series, leg.side, entry_px, entry_day, entry_bar, exit_day, exit_bar);

    Some(TradeLegRow {
        trade_id,
        leg_id,
        entry_date: entry_day,
        exit_date: exit_day,
        expiry,
        opt: OptType::Ce, // placeholder; bull/bear pairing matches FUT BUY/SELL
        side: leg.side,
        strike_x100: 0,
        qty: leg.lots as i64 * strat.lot_size,
        entry_minute: idata::types::SESSION_START_MIN + entry_bar,
        exit_minute: idata::types::SESSION_START_MIN + exit_bar,
        entry_spot_x100: entry_px, // %P&L = net / entry price
        exit_spot_x100: exit_px,
        raw_entry_x100: raw_entry,
        raw_exit_x100: raw_exit,
        entry_x100: entry_px,
        exit_x100: exit_px,
        net_pnl_x100: net,
        mae_pct,
        mfe_pct,
        exit_reason: ExitReason::Time,
        roll_count: 0,
        segment: 0,
    })
}

struct LegCtx {
    leg_id: u32,
    exp_days: i32,
    expiry: NaiveDate,
    strike: i64,
    opt: OptType,
    side: PosSide,
    qty: i64,
    entry_minute: u16,
    entry_px: i64,
    raw_entry: i64,
    entry_spot: i64,
    entry_day: NaiveDate,
    entry_bar: u16,
    exit_day: NaiveDate,
    exit_bar: u16,
}

/// Price a whole trade under a portfolio (overall) SL/target: scan the shared
/// holding window minute-by-minute, exit all legs together when combined MTM
/// breaches. Requires all legs to share the entry/exit schedule.
fn price_trade_overall(
    store: &DataStore,
    strat: &Strategy,
    ov: &OverallStop,
    cycle: NaiveDate,
    trade_id: u32,
    entry_override: Option<NaiveDate>,
    entry_bar_override: Option<u16>,
) -> Option<Vec<TradeLegRow>> {
    let trading = store.trading();
    let mut ctxs: Vec<LegCtx> = Vec::with_capacity(strat.legs.len());
    for (li, leg) in strat.legs.iter().enumerate() {
        let expiry = leg_traded_expiry(store.expiries(), cycle, leg.expiry)?;
        let entry_anchor = entry_anchor_expiry(store.expiries(), cycle, leg.expiry)?;
        let entry_day = match entry_override {
            Some(d) => d,
            None => trading.trading_day_before(entry_anchor, leg.entry.days_before_expiry)?,
        };
        let exit_day = trading.trading_day_before(expiry, leg.exit.days_before_expiry)?;
        if exit_day < entry_day {
            return None;
        }
        let entry_bar = entry_bar_override.unwrap_or(leg.entry.bar()?);
        let exit_bar = leg.exit.bar()?;
        let snap = store.day(entry_day)?;
        let exp_days = to_days(expiry);
        let entry_spot = snap.spot_bar(entry_bar)?[3] as i64;
        let strike = resolve_strike(
            snap.as_ref(), exp_days, entry_bar, entry_spot, leg.opt_type, leg.strike,
            (leg.strike_gap * 100.0).round() as i64, leg.strike_buffer,
        )?;
        let raw_entry = snap.contract_bar(exp_days, strike, leg.opt_type, entry_bar)?.close as i64;
        let entry_px = apply_slippage(raw_entry, leg.side, true, strat.slippage_pct);
        ctxs.push(LegCtx {
            leg_id: li as u32 + 1,
            exp_days,
            expiry,
            strike,
            opt: leg.opt_type,
            side: leg.side,
            qty: leg.lots as i64 * strat.lot_size,
            entry_minute: leg.entry.minute_of_day,
            entry_px,
            raw_entry,
            entry_spot,
            entry_day,
            entry_bar,
            exit_day,
            exit_bar,
        });
    }
    if ctxs.is_empty() {
        return None;
    }
    // Overall mode requires a shared schedule across legs.
    let e0d = ctxs[0].entry_day;
    let e0b = ctxs[0].entry_bar;
    let x0d = ctxs[0].exit_day;
    let x0b = ctxs[0].exit_bar;
    if ctxs.iter().any(|c| c.entry_day != e0d || c.entry_bar != e0b || c.exit_day != x0d || c.exit_bar != x0b) {
        return None;
    }

    // All POINTS, no rupees: total premium deployed (Σ entry premium points).
    let total_prem: f64 = ctxs.iter().map(|c| c.entry_px as f64 / 100.0).sum();
    let entry_spot0 = ctxs[0].entry_spot;
    // Returns (is_underlying, threshold). MTM thresholds are in points; underlying
    // thresholds are spot points (×100).
    let level_thr = |lvl: crate::strategy::OverallLevel| -> (bool, f64) {
        match lvl.basis {
            OverallBasis::Amount | OverallBasis::Points => (false, lvl.value),
            OverallBasis::PremiumPct => (false, lvl.value / 100.0 * total_prem),
            OverallBasis::UnderlyingPts => (true, lvl.value * 100.0),
            OverallBasis::UnderlyingPct => (true, entry_spot0 as f64 * lvl.value / 100.0),
        }
    };
    let sl_lvl = ov.sl.map(level_thr);
    let tgt_lvl = ov.target.map(level_thr);

    let mut last_close: Vec<i64> = ctxs.iter().map(|c| c.raw_entry).collect();
    let mut mh: Vec<i64> = vec![i64::MIN; ctxs.len()];
    let mut ml: Vec<i64> = vec![i64::MAX; ctxs.len()];

    let days = trading.days();
    let i0 = days.binary_search(&e0d).ok()?;
    let i1 = days.binary_search(&x0d).ok()?;
    let mut exit_day = x0d;
    let mut exit_bar = x0b;
    let mut reason = ExitReason::Time;

    'scan: for (di, day) in days.iter().enumerate().take(i1 + 1).skip(i0) {
        let snap = match store.day(*day) {
            Some(s) => s,
            None => continue,
        };
        let start = if di == i0 { e0b + 1 } else { 0 };
        let end = if di == i1 { x0b } else { BARS_PER_DAY - 1 };
        for bar in start..=end {
            for (k, c) in ctxs.iter().enumerate() {
                if let Some(b) = snap.contract_bar(c.exp_days, c.strike, c.opt, bar) {
                    last_close[k] = b.close as i64;
                    mh[k] = mh[k].max(b.high as i64);
                    ml[k] = ml[k].min(b.low as i64);
                }
            }
            // Combined MTM in POINTS (Σ leg points, no quantity multiplication).
            let combined: f64 = ctxs
                .iter()
                .enumerate()
                .map(|(k, c)| {
                    let pnl = match c.side {
                        PosSide::Sell => c.entry_px - last_close[k],
                        PosSide::Buy => last_close[k] - c.entry_px,
                    };
                    pnl as f64 / 100.0
                })
                .sum();
            // Underlying spot move (×100) from entry, for underlying-basis overall.
            let spot_move = snap.spot_bar(bar).map(|s| (s[3] as i64 - entry_spot0) as f64);

            if let Some((is_ul, thr)) = sl_lvl {
                let hit = if is_ul {
                    spot_move.map(|m| m.abs() >= thr).unwrap_or(false)
                } else {
                    combined <= -thr
                };
                if hit {
                    reason = ExitReason::OverallSl;
                    exit_day = *day;
                    exit_bar = bar;
                    break 'scan;
                }
            }
            if let Some((is_ul, thr)) = tgt_lvl {
                let hit = if is_ul {
                    spot_move.map(|m| m.abs() >= thr).unwrap_or(false)
                } else {
                    combined >= thr
                };
                if hit {
                    reason = ExitReason::OverallTarget;
                    exit_day = *day;
                    exit_bar = bar;
                    break 'scan;
                }
            }
        }
    }

    let exit_snap = store.day(exit_day);
    let exit_spot = exit_snap
        .as_ref()
        .and_then(|s| s.spot_bar(exit_bar))
        .map(|s| s[3] as i64)
        .unwrap_or(0);

    let mut rows = Vec::with_capacity(ctxs.len());
    for (k, c) in ctxs.iter().enumerate() {
        let raw_exit = last_close[k];
        let exit_px = apply_slippage(raw_exit, c.side, false, strat.slippage_pct);
        let net = match c.side {
            PosSide::Sell => c.entry_px - exit_px,
            PosSide::Buy => exit_px - c.entry_px,
        };
        let (mae_pct, mfe_pct) = compute_mae_mfe(
            c.side,
            c.entry_px,
            c.entry_spot,
            if mh[k] == i64::MIN { raw_exit } else { mh[k] },
            if ml[k] == i64::MAX { raw_exit } else { ml[k] },
            exit_px,
            reason,
        );
        rows.push(TradeLegRow {
            trade_id,
            leg_id: c.leg_id,
            entry_date: c.entry_day,
            exit_date: exit_day,
            expiry: c.expiry,
            opt: c.opt,
            side: c.side,
            strike_x100: c.strike,
            qty: c.qty,
            entry_minute: c.entry_minute,
            exit_minute: idata::types::SESSION_START_MIN + exit_bar,
            entry_spot_x100: c.entry_spot,
            exit_spot_x100: exit_spot,
            raw_entry_x100: c.raw_entry,
            raw_exit_x100: raw_exit,
            entry_x100: c.entry_px,
            exit_x100: exit_px,
            net_pnl_x100: net,
            mae_pct,
            mfe_pct,
            exit_reason: reason,
            roll_count: 0,
            segment: 0,
        });
    }
    Some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use idata::dates::to_days;
    use idata::snapshot::{Bar, DaySnapshotBuilder};
    use idata::types::{BARS_PER_DAY, SESSION_START_MIN};
    use idata::DataStore;
    use std::path::PathBuf;

    use crate::strategy::TimingSpec;

    fn tmp_root(tag: &str) -> PathBuf {
        let pid = std::process::id();
        let p = std::env::temp_dir().join(format!("iengine_{tag}_{pid}"));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn leg_atm_sell_ce(stop: StopSpec) -> Leg {
        Leg {
            segment: Segment::Options,
            opt_type: OptType::Ce,
            side: PosSide::Sell,
            lots: 1,
            expiry: ExpiryType::Weekly,
            strike: StrikeMode::Atm,
            entry: TimingSpec { days_before_expiry: 1, minute_of_day: 9 * 60 + 27 },
            exit: TimingSpec { days_before_expiry: 0, minute_of_day: 15 * 60 + 15 },
            stop,
            re_entry: None,
            ul_hypothetical: false,
            ul_cost: 0.0,
            strike_gap: 0.0,
            strike_buffer: None,
        }
    }

    /// Build a 2-day store: entry day 2025-01-29, expiry/exit 2025-01-30.
    /// The exit-day CE@23000 series is supplied by the caller per bar.
    fn build_store(tag: &str, exit_bars: &[(u16, Bar)]) -> (PathBuf, DataStore) {
        let root = tmp_root(tag);
        let snap_dir = root.join("NIFTY/snapshots");
        std::fs::create_dir_all(&snap_dir).unwrap();
        let entry_day = d(2025, 1, 29);
        let exit_day = d(2025, 1, 30);
        let exp = to_days(exit_day);

        let mut e = DaySnapshotBuilder::new("NIFTY", to_days(entry_day), BARS_PER_DAY, SESSION_START_MIN);
        e.set_spot(12, 2_301_000, 2_302_000, 2_300_000, 2_301_000);
        // entry CE@23000 close 100.00
        e.set_contract(exp, 2_300_000, OptType::Ce, 12, Bar { open: 10000, high: 10100, low: 9900, close: 10000, volume: 100 });
        e.write(&snap_dir.join("2025-01-29.its2")).unwrap();

        let mut x = DaySnapshotBuilder::new("NIFTY", to_days(exit_day), BARS_PER_DAY, SESSION_START_MIN);
        x.set_spot(360, 2_310_000, 2_311_000, 2_309_000, 2_310_000);
        for (bar, b) in exit_bars {
            x.set_contract(exp, 2_300_000, OptType::Ce, *bar, *b);
        }
        x.write(&snap_dir.join("2025-01-30.its2")).unwrap();

        std::fs::write(
            root.join("NIFTY/expiries.json"),
            serde_json::to_vec(&serde_json::json!({"0": "2025-01-30"})).unwrap(),
        )
        .unwrap();
        let store = DataStore::open(&root, "NIFTY").unwrap();
        (root, store)
    }

    fn strat(leg: Leg) -> Strategy {
        Strategy { symbol: "NIFTY".into(), lot_size: 75, slippage_pct: 0.0, legs: vec![leg], overall: None, filter: None, spot_adjust: None, rollover_min_days: None, rollover_reentry: false, square_off: Default::default(), rollover_strike_mode: Default::default() }
    }

    #[test]
    fn scheduled_exit_when_no_stop() {
        // Exit-day: scheduled bar 360 close 20.00; no SL/target.
        let (root, store) = build_store("sched", &[(360, Bar { open: 2100, high: 2200, low: 1900, close: 2000, volume: 1 })]);
        let res = run_backtest(&store, &strat(leg_atm_sell_ce(StopSpec::default())), d(2025, 1, 1), d(2025, 1, 31)).unwrap();
        assert_eq!(res.rows.len(), 1);
        let r = &res.rows[0];
        assert_eq!(r.exit_reason, ExitReason::Time);
        assert_eq!(r.net_pnl_x100, 8000); // 100 - 20
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stop_loss_hits_intraday() {
        // SELL CE @100, SL 50% → SL price 150. A mid-session bar spikes high to 160.
        let stop = StopSpec { sl: Some(StopLevel { basis: StopBasis::Pct, value: 50.0 }), target: None, trail: None, sl_buffer: None, breakeven: None };
        let (root, store) = build_store(
            "sl",
            &[
                (100, Bar { open: 12000, high: 16000, low: 11800, close: 15500, volume: 1 }), // high 160 >= 150
                (360, Bar { open: 2100, high: 2200, low: 1900, close: 2000, volume: 1 }),
            ],
        );
        let res = run_backtest(&store, &strat(leg_atm_sell_ce(stop)), d(2025, 1, 1), d(2025, 1, 31)).unwrap();
        let r = &res.rows[0];
        assert_eq!(r.exit_reason, ExitReason::StopLoss);
        assert_eq!(r.raw_exit_x100, 15000); // filled at SL level 150.00
        assert_eq!(r.net_pnl_x100, -5000); // 100 - 150 = -50
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn target_hits_intraday() {
        // SELL CE @100, target 40% → target price 60. A bar dips low to 55.
        let stop = StopSpec { sl: None, target: Some(StopLevel { basis: StopBasis::Pct, value: 40.0 }), trail: None, sl_buffer: None, breakeven: None };
        let (root, store) = build_store(
            "tgt",
            &[
                (50, Bar { open: 8000, high: 8200, low: 5500, close: 6000, volume: 1 }), // low 55 <= 60
                (360, Bar { open: 2100, high: 2200, low: 1900, close: 2000, volume: 1 }),
            ],
        );
        let res = run_backtest(&store, &strat(leg_atm_sell_ce(stop)), d(2025, 1, 1), d(2025, 1, 31)).unwrap();
        let r = &res.rows[0];
        assert_eq!(r.exit_reason, ExitReason::Target);
        assert_eq!(r.raw_exit_x100, 6000); // target 60.00
        assert_eq!(r.net_pnl_x100, 4000); // 100 - 60
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn trailing_stop_arms_and_exits() {
        // SELL CE @100, trail trigger 30 pts / trail 10 pts.
        // Bar A: low 60 → favorable 40 >= 30 → armed; best=60 → stop=70.
        // Bar B: high 75 >= 70 → trailing exit at 70.
        let stop = StopSpec {
            sl: None,
            target: None,
            trail: Some(TrailSpec { basis: StopBasis::Points, trigger: 30.0, trail: 10.0 }),
            sl_buffer: None,
            breakeven: None,
        };
        let (root, store) = build_store(
            "trail",
            &[
                (30, Bar { open: 7000, high: 7200, low: 6000, close: 6500, volume: 1 }), // best=60
                (40, Bar { open: 6800, high: 7600, low: 6700, close: 7400, volume: 1 }), // high 76 >= 70
                (360, Bar { open: 2100, high: 2200, low: 1900, close: 2000, volume: 1 }),
            ],
        );
        let res = run_backtest(&store, &strat(leg_atm_sell_ce(stop)), d(2025, 1, 1), d(2025, 1, 31)).unwrap();
        let r = &res.rows[0];
        assert_eq!(r.exit_reason, ExitReason::TrailingStop);
        assert_eq!(r.raw_exit_x100, 7000); // best 60 + trail 10 = 70
        assert_eq!(r.net_pnl_x100, 3000); // 100 - 70
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn re_entry_after_sl_same_day() {
        use crate::strategy::ReEntry;
        let root = tmp_root("reentry");
        let snap_dir = root.join("NIFTY/snapshots");
        std::fs::create_dir_all(&snap_dir).unwrap();
        let day = d(2025, 1, 30);
        let exp = to_days(day);
        let mut x = DaySnapshotBuilder::new("NIFTY", to_days(day), BARS_PER_DAY, SESSION_START_MIN);
        x.set_spot(1, 2_300_000, 2_300_000, 2_300_000, 2_300_000); // entry bar 1
        x.set_spot(51, 2_300_000, 2_300_000, 2_300_000, 2_300_000); // re-entry bar
        let ce = |o, h, l, c| Bar { open: o, high: h, low: l, close: c, volume: 1 };
        x.set_contract(exp, 2_300_000, OptType::Ce, 1, ce(10000, 10000, 10000, 10000)); // entry 100
        x.set_contract(exp, 2_300_000, OptType::Ce, 50, ce(12000, 16000, 11800, 15500)); // SL 150 hit
        x.set_contract(exp, 2_300_000, OptType::Ce, 51, ce(10000, 10000, 10000, 10000)); // re-entry 100
        x.set_contract(exp, 2_300_000, OptType::Ce, 360, ce(2100, 2200, 1900, 2000)); // sched 20
        x.write(&snap_dir.join("2025-01-30.its2")).unwrap();
        std::fs::write(root.join("NIFTY/expiries.json"), serde_json::to_vec(&serde_json::json!({"0":"2025-01-30"})).unwrap()).unwrap();
        let store = DataStore::open(&root, "NIFTY").unwrap();

        let leg = Leg {
            segment: Segment::Options,
            opt_type: OptType::Ce, side: PosSide::Sell, lots: 1, expiry: ExpiryType::Weekly,
            strike: StrikeMode::Atm,
            entry: TimingSpec { days_before_expiry: 0, minute_of_day: 9 * 60 + 16 }, // bar 1
            exit: TimingSpec { days_before_expiry: 0, minute_of_day: 15 * 60 + 15 }, // bar 360
            stop: StopSpec { sl: Some(StopLevel { basis: StopBasis::Pct, value: 50.0 }), target: None, trail: None, sl_buffer: None, breakeven: None },
            re_entry: Some(ReEntry { max: 1, fresh: true, sl_count: None, sl_mode: None, target_count: None, target_mode: None, lazy_opt: None, lazy_side: None, lazy_strike: None }),
            ul_hypothetical: false, ul_cost: 0.0,
            strike_gap: 0.0, strike_buffer: None,
        };
        let res = run_backtest(&store, &strat(leg), d(2025, 1, 1), d(2025, 1, 31)).unwrap();
        assert_eq!(res.rows.len(), 2); // original + 1 re-entry
        assert_eq!(res.rows[0].exit_reason, ExitReason::StopLoss);
        assert_eq!(res.rows[0].net_pnl_x100, -5000); // 100 - 150
        assert_eq!(res.rows[1].exit_reason, ExitReason::Time);
        assert_eq!(res.rows[1].net_pnl_x100, 8000); // 100 - 20
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn entry_filter_blocks_weekday() {
        // Entry day is Wed 2025-01-29; filter allows Mondays only → no trades.
        let (root, store) = build_store("filt", &[(360, Bar { open: 2100, high: 2200, low: 1900, close: 2000, volume: 1 })]);
        let mut s = strat(leg_atm_sell_ce(StopSpec::default()));
        s.filter = Some(crate::strategy::EntryFilter { weekdays: vec![1], allow_dates: vec![], block_dates: vec![], segments: vec![] });
        let res = run_backtest(&store, &s, d(2025, 1, 1), d(2025, 1, 31)).unwrap();
        assert_eq!(res.rows.len(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn slippage_directions() {
        assert_eq!(apply_slippage(10000, PosSide::Sell, true, 1.0), 9900);
        assert_eq!(apply_slippage(10000, PosSide::Sell, false, 1.0), 10100);
        assert_eq!(apply_slippage(10000, PosSide::Buy, true, 1.0), 10100);
        assert_eq!(apply_slippage(10000, PosSide::Buy, false, 1.0), 9900);
    }

    #[test]
    fn nearest_and_offsets() {
        let strikes = [2_295_000i64, 2_300_000, 2_305_000, 2_310_000];
        let iv = grid_interval(&strikes);
        assert_eq!(nearest_idx(&strikes, 2_301_000), Some(1));
        assert_eq!(resolve_offset_strike(&strikes, 2_301_000, OptType::Ce, StrikeMode::Otm(1), iv), Some(2_305_000));
        assert_eq!(resolve_offset_strike(&strikes, 2_301_000, OptType::Pe, StrikeMode::Otm(1), iv), Some(2_295_000));
        assert_eq!(resolve_offset_strike(&strikes, 2_301_000, OptType::Ce, StrikeMode::Itm(1), iv), Some(2_295_000));
    }

    #[test]
    fn premium_pick_tiebreaks() {
        // Two strikes equidistant in premium from target → nearer ATM wins.
        let chain = [(2_295_000i64, 5000i64), (2_305_000, 5000)];
        // target 50.00, atm 23000 → both |prem-target|=0, |strike-atm| 5000 each,
        // CE prefers higher strike.
        assert_eq!(pick_by_premium(&chain, 5000, 2_300_000, OptType::Ce), Some(2_305_000));
        assert_eq!(pick_by_premium(&chain, 5000, 2_300_000, OptType::Pe), Some(2_295_000));
    }
}
