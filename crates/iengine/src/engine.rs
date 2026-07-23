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
    /// Cross-index (Midcap) spot adjustment with its OWN pct/direction, independent
    /// of `strat.spot_adjust` (the NIFTY one). When set, a Midcap-index breach can
    /// truncate the whole NIFTY trade (earliest of NIFTY-vs-Midcap wins), mirroring
    /// the EOD `midcap_spot_adjustment`. Requires `midcap100` to be loaded.
    pub midcap_spot_adjust: Option<crate::strategy::SpotAdjust>,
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
            midcap_spot_adjust: None,
        }
    }

    /// Enable the cross-index Midcap spot adjustment with its own config, loading
    /// the Midcap index store (`symbol`) if it isn't already open. No-op when `adj`
    /// is None — so the NIFTY-only path stays byte-identical.
    pub fn with_midcap_spot_adjust(
        mut self,
        data_dir: &std::path::Path,
        symbol: &str,
        adj: Option<crate::strategy::SpotAdjust>,
    ) -> Self {
        if let Some(a) = adj {
            self.midcap_spot_adjust = Some(a);
            if self.midcap100.is_none() {
                self.midcap100 = DataStore::open(data_dir, symbol).ok();
            }
        }
        self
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
    /// Underlying (NIFTY index) spot adjustment (whole trade exits together).
    SpotAdjust,
    /// Cross-index (Midcap) spot adjustment (whole trade exits together).
    MidcapSpotAdjust,
    /// Square-off COMPLETE: collateral exit forced by another leg's SL/target.
    CompleteStopLoss,
    CompleteTarget,
    /// Filter/segment window ended before the trade's natural expiry — the open
    /// trade is squared off on the segment's last trading day; no re-entry after.
    FilterEnd,
    /// Backtest date-range (To date) ended before the trade's natural exit — the
    /// open trade is squared off on the range's last trading day.
    RangeEnd,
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
    /// Lot count (not multiplied by lot_size) — the scale factor for `net_pnl_x100`.
    /// Kept separate from `qty` (= lots * lot_size) so `net_pnl_x100` reflects
    /// "how many lots you traded" while entry/exit prices stay per-unit premium.
    pub lots: i64,
    pub entry_minute: u16,
    pub exit_minute: u16,
    pub entry_spot_x100: i64,
    pub exit_spot_x100: i64,
    pub raw_entry_x100: i64,
    pub raw_exit_x100: i64,
    pub entry_x100: i64,
    pub exit_x100: i64,
    /// P&L in price-points (`*100`), scaled by `lots` — lots=1 leaves this equal
    /// to the raw per-unit price difference (unchanged from single-lot trades).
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
    /// Set when the traded strike had to be shifted off the resolved/fixed strike
    /// because it wasn't tradeable (no liquidity / not listed) — carries the human
    /// reason (from→to, toward ATM) for the tradesheet "Strike Shift Reason".
    /// `None` when the strike was taken exactly as resolved.
    pub strike_shift: Option<String>,
}

/// One skipped (not-taken) trade, with the reason a leg couldn't be priced —
/// surfaced to the user (tradesheet "Skips" sheet) so a gap is explained, never
/// silent. `trade_id` is the sequence number the trade WOULD have had.
#[derive(Debug, Clone)]
pub struct SkipInfo {
    pub trade_id: u32,
    pub entry_date: NaiveDate,
    pub reason: String,
}

/// Backtest output.
#[derive(Debug, Default)]
pub struct BacktestResult {
    pub rows: Vec<TradeLegRow>,
    /// Trades skipped for missing entry/exit/spot data.
    pub skipped: u32,
    /// Per-skip diagnostics (one row per skipped trade), parallel to `skipped`.
    pub skips: Vec<SkipInfo>,
}

thread_local! {
    /// The reason the most recent leg failed to price. Leaf pricing points set it
    /// at the exact spot they return `None`; the skip sites `take` it. Thread-local
    /// so the optimizer's parallel combos never cross-contaminate (each backtest is
    /// otherwise sequential). Advisory only — the authoritative skip COUNT comes
    /// from the real pricing path; this just labels it.
    static SKIP_REASON: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Record why a leg couldn't be priced, then yield `None` for `?`-propagation.
fn note_skip<T>(reason: String) -> Option<T> {
    SKIP_REASON.with(|c| *c.borrow_mut() = Some(reason));
    None
}

/// Consume the pending skip reason (clears it), or a generic fallback.
fn take_skip_reason() -> String {
    SKIP_REASON
        .with(|c| c.borrow_mut().take())
        .unwrap_or_else(|| "no tradeable market data for a leg".to_string())
}

/// Short "CE"/"PE" tag for skip messages.
fn opt_tag(o: OptType) -> &'static str {
    match o {
        OptType::Ce => "CE",
        OptType::Pe => "PE",
    }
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
    bs_params: crate::bs::BsParams,
) -> Option<i64> {
    let strikes = snap.strikes_for(exp_days);
    if strikes.is_empty() {
        return None;
    }
    let interval = if gap_x100 > 0 { gap_x100 } else { grid_interval(strikes) };

    let base =
        resolve_strike_base(snap, strikes, exp_days, bar, spot_x100, opt, mode, interval, bs_params)?;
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
    bs_params: crate::bs::BsParams,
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
        // DELTA: strike whose |Black-Scholes delta| is closest to `target`.
        // IV is back-solved per strike from its close premium; the sign of delta
        // is implied by `opt`, so we compare on |delta|. Tie-break mirrors
        // `pick_by_premium`: nearest to ATM, then CE prefers higher / PE lower.
        StrikeMode::Delta { target } => {
            let s = spot_x100 as f64 / 100.0;
            let t = crate::bs::year_fraction(
                snap.date_days,
                exp_days,
                idata::types::SESSION_START_MIN + bar,
            );
            let tgt = target.abs();
            chain
                .iter()
                .filter_map(|(k_x100, px_x100)| {
                    let k = *k_x100 as f64 / 100.0;
                    let price = *px_x100 as f64 / 100.0;
                    let iv = crate::bs::implied_vol(price, s, k, t, bs_params, opt)?;
                    let d = crate::bs::bs_delta(s, k, t, bs_params, iv, opt).abs();
                    Some((*k_x100, (d - tgt).abs()))
                })
                .min_by(|a, b| {
                    a.1.partial_cmp(&b.1)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then((a.0 - atm_strike).abs().cmp(&(b.0 - atm_strike).abs()))
                        .then(match opt {
                            OptType::Ce => b.0.cmp(&a.0),
                            OptType::Pe => a.0.cmp(&b.0),
                        })
                })
                .map(|x| x.0)
        }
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

/// The EXIT ANCHOR expiry for a leg given the cycle anchor `cycle`: the expiry the
/// trade's scheduled exit is measured from. Weekly/Monthly anchor to the current
/// expiry; NEXT_WEEKLY/NEXT_MONTHLY anchor to the NEXT expiry of that type (Ek+1).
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

/// Contract a leg holds in a SYNCHRONIZED WEEKLY ROLL, given the shared weekly
/// exit `boundary`. All legs exit at `boundary`; only the CONTRACT differs by
/// tenor: weekly legs hold the boundary weekly itself; monthly legs hold a
/// monthly resolved relative to the boundary — `shift` = nearest monthly
/// STRICTLY AFTER the boundary (pre-roll in expiry week), else the nearest
/// monthly ON OR AFTER it (ride the current month to expiry).
fn sync_contract_expiry(
    cal: &idata::ExpiryCalendar,
    boundary: NaiveDate,
    et: ExpiryType,
    shift: bool,
) -> Option<NaiveDate> {
    let is_monthly = |e: &NaiveDate| cal.kind(*e) == Some(ExpiryKind::Monthly);
    match et {
        ExpiryType::Weekly => Some(boundary),
        ExpiryType::NextWeekly => cal.all().iter().copied().find(|e| *e > boundary),
        ExpiryType::Monthly => cal
            .all()
            .iter()
            .copied()
            .find(|e| is_monthly(e) && (if shift { *e > boundary } else { *e >= boundary })),
        ExpiryType::NextMonthly => {
            let base = cal
                .all()
                .iter()
                .copied()
                .find(|e| is_monthly(e) && (if shift { *e > boundary } else { *e >= boundary }))?;
            cal.all().iter().copied().find(|e| *e > base && is_monthly(e))
        }
    }
}

/// The option CONTRACT a leg trades, given its (possibly rolled) `exit_anchor`.
/// Plain Weekly/Monthly trade the exit-anchor expiry itself; NEXT_WEEKLY /
/// NEXT_MONTHLY trade ONE expiry of that type BEYOND the exit anchor — so at the
/// scheduled exit (Ek+1) the contract (Ek+2) still has ~1 cycle of life left.
/// This is the ONLY difference from a plain weekly/monthly trade; entry/exit
/// dates, spot-adjust, re-entry, filter, overlay etc. all key off the anchors.
fn traded_contract_expiry(
    cal: &idata::ExpiryCalendar,
    exit_anchor: NaiveDate,
    et: ExpiryType,
) -> Option<NaiveDate> {
    match et {
        ExpiryType::Weekly | ExpiryType::Monthly => Some(exit_anchor),
        ExpiryType::NextWeekly | ExpiryType::NextMonthly => {
            next_expiry_of_type(cal, exit_anchor, et)
        }
    }
}

/// leg[0]'s entry `(day,bar)` and scheduled-exit `(day,bar)` window under the
/// active trade type — bounds the spot-adjustment scan and the re-entry cascade.
/// `rolled=true` extends the positional exit to the rolled contract (re-entry
/// boundary); `false` gives the raw per-cycle exit (initial cap). Intraday exits
/// the same day; BTST exits the next trading day at `restart_bar`. For the daily
/// plans `rolled` is a no-op (they never roll). Keeps the Dte derivation
/// byte-identical to the pre-existing inline code.
#[allow(clippy::too_many_arguments)]
fn leg0_window(
    store: &DataStore,
    strat: &Strategy,
    l0: &Leg,
    cycle: NaiveDate,
    entry_override: Option<NaiveDate>,
    entry_bar_override: Option<u16>,
    exit_plan: ExitPlan,
    rolled: bool,
) -> Option<(NaiveDate, u16, NaiveDate, u16)> {
    let cal = store.expiries();
    let trading = store.trading();
    let base = leg_traded_expiry(cal, cycle, l0.expiry)?;
    let ed = match entry_override {
        Some(d) => d,
        None => trading.trading_day_before(base, l0.entry.days_before_expiry)?,
    };
    let eb = entry_bar_override.unwrap_or(l0.entry.bar()?);
    let (xd, xb) = match exit_plan {
        ExitPlan::Dte => {
            let exp0 = if rolled { rolled_expiry(store, strat, l0, base).0 } else { base };
            (trading.trading_day_before(exp0, l0.exit.days_before_expiry)?, l0.exit.bar()?)
        }
        ExitPlan::SameDay => (ed, l0.exit.bar()?),
        ExitPlan::NextDay { restart_bar } => {
            (next_trading_day(store, ed)?, restart_bar.unwrap_or(l0.exit.bar()?))
        }
    };
    Some((ed, eb, xd, xb))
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
        // Cap EVERY day at the exit-of-day bar (not just the final day): spot
        // adjustment only re-centers within the entry→exit-time window, so no
        // re-entry opens after the exit time on any day of a multi-day hold — the
        // position just holds past it (user rule: "no re-entry after exit time").
        let end = exit_bar;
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
                r.net_pnl_x100 = (match r.side {
                    PosSide::Sell => r.entry_x100 - r.exit_x100,
                    PosSide::Buy => r.exit_x100 - r.entry_x100,
                }) * r.lots;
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

fn truncate_to_cap(rows: &mut [TradeLegRow], cap: (NaiveDate, u16), store: &DataStore, strat: &Strategy, reason: ExitReason) {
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
                r.net_pnl_x100 = (match r.side {
                    PosSide::Sell => r.entry_x100 - r.exit_x100,
                    PosSide::Buy => r.exit_x100 - r.entry_x100,
                }) * r.lots;
                r.exit_date = cd;
                r.exit_minute = idata::types::SESSION_START_MIN + cb;
                r.exit_spot_x100 = snap.spot_bar(cb).map(|s| s[3] as i64).unwrap_or(r.exit_spot_x100);
                r.exit_reason = reason;
                recompute_leg_mae_mfe(store, r);
            }
        }
    }
}

/// Force every still-open (Time-exit) leg to square off on `day` — used when a
/// filter/segment window ends before the trade's natural expiry. Each leg exits
/// at its OWN scheduled exit minute on the segment's last trading day; legs that
/// already closed earlier (SL/target, or on/before `day`) are left untouched.
fn clamp_rows_to_filter_end(rows: &mut [TradeLegRow], day: NaiveDate, store: &DataStore, strat: &Strategy, reason: ExitReason) {
    for r in rows.iter_mut() {
        if r.entry_date > day {
            continue; // segment opened after the window (dropped by caller) — never clamp it
        }
        if r.exit_date <= day {
            continue; // already exits within the segment window
        }
        // Any exit landing PAST the window is clamped to the segment's last trading
        // day as FILTER END, regardless of reason: a SPOT ADJ / SL / Target breach
        // that fired outside the allowed window didn't occur within it.
        let cb = r.exit_minute - idata::types::SESSION_START_MIN;
        let exp = to_days(r.expiry);
        if let Some(snap) = store.day(day) {
            if let Some(b) = snap.contract_bar(exp, r.strike_x100, r.opt, cb) {
                let raw = b.close as i64;
                r.raw_exit_x100 = raw;
                r.exit_x100 = apply_slippage(raw, r.side, false, strat.slippage_pct);
                r.net_pnl_x100 = (match r.side {
                    PosSide::Sell => r.entry_x100 - r.exit_x100,
                    PosSide::Buy => r.exit_x100 - r.entry_x100,
                }) * r.lots;
                r.exit_date = day;
                r.exit_spot_x100 = snap.spot_bar(cb).map(|s| s[3] as i64).unwrap_or(r.exit_spot_x100);
                r.exit_reason = reason;
                recompute_leg_mae_mfe(store, r);
            }
        }
    }
}

/// Daily-cadence backtest for Intraday / BTST: one trade per eligible trading
/// day in `[from, to]`. Reuses `price_trade` (all strike modes incl. delta,
/// wait&trade, per-leg SL/target/trail, overall-stop, reporting) via the
/// `SameDay` / `NextDay` exit plans. The date-range filter (`filter.segments`)
/// and the weekday/allow/block filter gate which days may open a trade.
fn run_daily(
    store: &DataStore,
    strat: &Strategy,
    aux: &AuxStores,
    from: NaiveDate,
    to: NaiveDate,
) -> anyhow::Result<BacktestResult> {
    let is_btst = matches!(strat.trade_type, crate::strategy::TradeType::Btst);
    let mut result = BacktestResult::default();
    let mut trade_id: u32 = 0;
    // Fresh strikes only (rollover-fixed is positional); price_trade needs a slice.
    let mut fixed_strikes: Vec<Option<i64>> = vec![None; strat.legs.len()];

    let days: Vec<NaiveDate> = store
        .trading()
        .days()
        .iter()
        .copied()
        .filter(|d| *d >= from && *d <= to)
        .collect();

    // Date-range filter (patches). Empty = no date-range restriction.
    let segments: Vec<(NaiveDate, NaiveDate)> =
        strat.filter.as_ref().map(|f| f.segments.clone()).unwrap_or_default();

    // BTST "delayed restart" exit bar (next-day open minute), if configured.
    let restart_bar = strat.btst_restart_min.and_then(idata::types::session_bar_index);
    let exit_plan = if is_btst {
        ExitPlan::NextDay { restart_bar }
    } else {
        ExitPlan::SameDay
    };

    for day in days {
        // Date-range filter: only open a trade on days inside a segment.
        if !segments.is_empty() && !segments.iter().any(|(s, e)| day >= *s && day <= *e) {
            continue;
        }
        // Weekday / allow-list / block-list filter.
        if let Some(f) = &strat.filter {
            if !f.allows(day) {
                continue;
            }
        }
        trade_id += 1;
        match price_trade(store, strat, aux, day, trade_id, Some(day), None, &mut fixed_strikes, exit_plan) {
            Some(mut rows) if !rows.is_empty() => result.rows.append(&mut rows),
            _ => {
                result.skips.push(SkipInfo { trade_id, entry_date: day, reason: take_skip_reason() });
                trade_id -= 1;
                result.skipped += 1;
            }
        }
    }
    Ok(result)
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
    // Intraday / BTST use a daily cadence (one trade per eligible trading day),
    // reusing the same per-leg pricing (strike modes, delta, wait&trade, SL/
    // target, overall-stop, reporting). Positional keeps the DTE schedule below.
    if !matches!(strat.trade_type, crate::strategy::TradeType::Positional) {
        return run_daily(store, strat, aux, from, to);
    }
    let trading = store.trading();
    let mut result = BacktestResult::default();
    let mut trade_id: u32 = 0;

    let cycles = cycle_expiries(store, &strat.legs[0]);
    let cal = store.expiries();
    // Data coverage bounds: a schedule outside available days would be clamped by
    // `trading_day_before`, fabricating bogus same-day trades. Skip those.
    let first_day = *trading.days().first().unwrap();
    let last_day = *trading.days().last().unwrap();

    // Range exit boundary: the last trading day on/before the To date. A trade
    // whose scheduled exit runs PAST this is squared off ON it (like a filter
    // segment's end), so the To date is honored as a hard EXIT edge — the final
    // trade ends on your To date instead of running past it into the next cycle.
    let range_end = trading.days().iter().rev().copied().find(|d| *d <= to);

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
                // Pick e_k = nearest expiry on/after the entry day. On a re-entry that
                // lands ON the just-traded expiry day, roll to the NEXT expiry instead
                // of re-trading the expiring contract (algotest patch model: "exit on
                // 6, re-enter on 6 INTO the next expiry").
                //
                // When the entry day ITSELF is an expiry and the user intends to enter
                // BEFORE expiry (entry DTE >= 1, i.e. not a T-0 expiry-day entry), skip
                // the expiring same-day contract and roll to the NEXT expiry so the
                // trade enters on the picked date and HOLDS INTO the next expiry
                // (user: "enter on my date, hold into the next expiry"). T-0 keeps the
                // intentional same-day expiry entry.
                let entry_on_expiry =
                    l0.entry.days_before_expiry >= 1 && cal.all().iter().any(|e| *e == current_entry);
                let e_k = {
                    let cand = if entry_on_expiry {
                        cal.all().iter().copied().filter(|e| *e > current_entry).min()
                    } else {
                        cal.all().iter().copied().filter(|e| *e >= current_entry).min()
                    };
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
                // When Re-entry Rollover is on, hold the NEXT expiry's contract from
                // day one (same continuous-roll semantics as the no-segments rollover
                // path below) instead of trading e_k's own contract to expiry.
                let cycle = if strat.rollover_reentry {
                    match next_expiry_of_type(cal, e_k, l0.expiry) {
                        Some(c) => c,
                        None => break,
                    }
                } else {
                    e_k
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
                let mut rows = match price_trade(store, strat, aux, cycle, trade_id, Some(current_entry), bar_override, &mut fixed_strikes, ExitPlan::Dte) {
                    Some(r) => r,
                    None => {
                        // On a data gap (no tradeable entry/expiry here), advance one
                        // trading day and keep scanning — so the segment still shows
                        // trades wherever data IS available, not stopping at the gap.
                        result.skips.push(SkipInfo { trade_id, entry_date: current_entry, reason: take_skip_reason() });
                        trade_id -= 1;
                        result.skipped += 1;
                        ci += 1;
                        continue;
                    }
                };
                prev_cycle = Some(e_k);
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
                    // Drop any spot-adjust/re-entry segment that OPENED after the
                    // window closed — a re-entry after the filter ends must not exist
                    // (EOD §5.3). Without this, clamp_rows_to_filter_end would stamp a
                    // last-in-seg exit on a segment whose entry is already past it,
                    // producing an exit-before-entry (negative-duration) row.
                    rows.retain(|r| r.entry_date <= last_in_seg);
                    clamp_rows_to_filter_end(&mut rows, last_in_seg, store, strat, ExitReason::FilterEnd);
                    // Safety: never emit a zero- or negative-duration row (e.g. a
                    // re-entry at the filter-end bar whose clamped exit == entry, or
                    // any exit that precedes entry). Applies to T0, T-N, all modes.
                    rows.retain(|r| (r.exit_date, r.exit_minute) > (r.entry_date, r.entry_minute));
                    result.rows.append(&mut rows);
                    break;
                }
                if strat.rollover_reentry {
                    for r in rows.iter_mut() {
                        if r.exit_reason == ExitReason::Time {
                            r.exit_reason = ExitReason::Rollover; // scheduled exit = roll boundary
                        }
                    }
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
            // Cycle = nearest weekly expiry on/after the entry date. But if the
            // fixed date IS an expiry and entry is T-1+ (not a T-0 expiry-day
            // entry), skip the expiring same-day contract and roll to the NEXT
            // expiry so the trade enters on the picked date and holds into it.
            let entry_on_expiry =
                strat.legs[0].entry.days_before_expiry >= 1 && cal.all().iter().any(|e| *e == d);
            let cand = if entry_on_expiry {
                cal.all().iter().copied().filter(|e| *e > d).min()
            } else {
                cal.all().iter().copied().filter(|e| *e >= d).min()
            };
            let cycle = match cand {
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
            match price_trade(store, strat, aux, cycle, trade_id, Some(d), None, &mut fixed_strikes, ExitPlan::Dte) {
                Some(mut rows) => result.rows.append(&mut rows),
                None => {
                    result.skips.push(SkipInfo { trade_id, entry_date: d, reason: take_skip_reason() });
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
    if strat.rollover_reentry || strat.sync_weekly_roll {
        let l0 = &strat.legs[0];
        // Synchronized weekly roll forces the WEEKLY cadence (all Tuesday expiries)
        // regardless of leg[0]'s tenor; standard rollover uses leg[0]'s cadence.
        let roll_cycles = if strat.sync_weekly_roll {
            cal.all().to_vec()
        } else {
            cycle_expiries(store, l0)
        };
        let mut prev_exit: Option<(NaiveDate, u16)> = None;
        // Sync roll only: the monthly contract each leg last traded, so its strike
        // stays fixed across the weekly re-entries and is re-selected ONLY when the
        // contract shifts to the next monthly expiry.
        let mut prev_contract: Vec<Option<NaiveDate>> = vec![None; strat.legs.len()];
        // User-defined start on an expiry: the FIRST rolled trade ENTERS on that
        // date and holds into the next expiry, instead of skipping the just-past
        // expiry's pair (user: "I selected 23, still showing 29"). T-1+ only; T-0
        // keeps its normal path. Only the first trade is clamped.
        let clamp_from = trading.days().iter().copied().find(|d| *d >= from);
        let clamp_start_on_expiry = clamp_from.map_or(false, |cf| {
            l0.entry.days_before_expiry >= 1 && cal.all().iter().any(|e| *e == cf)
        });
        let mut first_trade = true;
        for w in roll_cycles.windows(2) {
            let (e_k, e_next) = (w[0], w[1]);
            if e_next > last_day {
                continue;
            }
            let mut entry_day = match trading.trading_day_before(e_k, l0.entry.days_before_expiry) {
                Some(d) => d,
                None => continue,
            };
            // First trade only: clamp the entry up to the range-start expiry and
            // hold into e_next (which is strictly later), so the picked date is
            // honored instead of skipping to the next scheduled entry.
            if first_trade && clamp_start_on_expiry {
                if let Some(cf) = clamp_from {
                    if entry_day < from && e_next > cf {
                        entry_day = cf;
                    }
                }
            }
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
            // Sync roll: hold each MONTHLY leg's strike fixed while it stays on the
            // same monthly contract; clear its cached strike only when the contract
            // shifts to the next monthly expiry so it re-selects a fresh strike.
            // Weekly legs and all other modes are untouched.
            if strat.sync_weekly_roll {
                for (li, leg) in strat.legs.iter().enumerate() {
                    if matches!(leg.expiry, ExpiryType::Monthly | ExpiryType::NextMonthly) {
                        let contract = sync_contract_expiry(cal, e_next, leg.expiry, strat.monthly_expiry_shift);
                        if contract != prev_contract[li] {
                            fixed_strikes[li] = None; // contract shifted → fresh strike
                            prev_contract[li] = contract;
                        }
                    }
                }
            }
            trade_id += 1;
            first_trade = false;
            // Cycle anchor = the next expiry → traded contract & exit anchor to it;
            // entry_override forces entry onto E_k.
            match price_trade(store, strat, aux, e_next, trade_id, Some(entry_day), bar_override, &mut fixed_strikes, ExitPlan::Dte) {
                Some(mut rows) => {
                    for r in rows.iter_mut() {
                        if r.exit_reason == ExitReason::Time {
                            r.exit_reason = ExitReason::Rollover; // scheduled exit = roll boundary
                        }
                    }
                    // Square off on the To date: a rolled trade whose exit runs past
                    // the range end is clamped to it (final one-day trade ends on To).
                    if let Some(re) = range_end {
                        clamp_rows_to_filter_end(&mut rows, re, store, strat, ExitReason::RangeEnd);
                        rows.retain(|r| (r.exit_date, r.exit_minute) > (r.entry_date, r.entry_minute));
                    }
                    if let Some((d, m)) = rows.iter().map(|r| (r.exit_date, r.exit_minute)).max() {
                        prev_exit = Some((d, m - idata::types::SESSION_START_MIN));
                    }
                    result.rows.append(&mut rows);
                }
                None => {
                    result.skips.push(SkipInfo { trade_id, entry_date: entry_day, reason: take_skip_reason() });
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
    // User-defined start on an expiry: when the range start lands ON an expiry and
    // entry is T-1 or more (not a T-0 expiry-day entry), the FIRST trade ENTERS on
    // that date and HOLDS into the next expiry, instead of skipping the just-past
    // expiry's cycle (user: "enter on my date, hold into the next expiry"). T-0
    // keeps its same-day expiry entry through the normal path below. Only the
    // first trade is clamped; the rest follow the normal DTE schedule.
    let clamp_from = trading.days().iter().copied().find(|d| *d >= from);
    let clamp_start_on_expiry = clamp_from.map_or(false, |cf| {
        strat.legs[0].entry.days_before_expiry >= 1 && cal.all().iter().any(|e| *e == cf)
    });
    let mut first_trade = true;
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
        // First trade only: if the range start is an expiry day, enter ON it and
        // hold into this cycle's (strictly-later) expiry instead of the DTE anchor.
        let clamped = first_trade
            && clamp_start_on_expiry
            && clamp_from.map_or(false, |cf| cf < lead_expiry);
        let entry_day = if clamped { clamp_from.unwrap() } else { anchor };
        if entry_day < from || entry_day > to || entry_day < first_day {
            continue;
        }
        // Entry filter (weekday / block-date gate on the effective entry day).
        if let Some(f) = &strat.filter {
            if !f.allows(entry_day) {
                continue;
            }
        }

        // When this trade's scheduled entry day equals the previous trade's exit
        // day, force its entry bar to the previous exit bar (same-minute roll).
        let bar_override = match prev_exit {
            Some((pd, pb)) if pd == entry_day => Some(pb),
            _ => None,
        };

        trade_id += 1;
        first_trade = false;
        let entry_override = if clamped { Some(entry_day) } else { None };
        match price_trade(store, strat, aux, cycle, trade_id, entry_override, bar_override, &mut fixed_strikes, ExitPlan::Dte) {
            Some(mut rows) => {
                // Square off on the To date: a trade whose exit runs past the range
                // end is clamped to it (final trade ends on your To date).
                if let Some(re) = range_end {
                    clamp_rows_to_filter_end(&mut rows, re, store, strat, ExitReason::RangeEnd);
                    rows.retain(|r| (r.exit_date, r.exit_minute) > (r.entry_date, r.entry_minute));
                }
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
                result.skips.push(SkipInfo { trade_id, entry_date: entry_day, reason: take_skip_reason() });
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
    exit_plan: ExitPlan,
) -> Option<Vec<TradeLegRow>> {
    // Spot-adjustment cap (whole-trade exit on underlying breach), from leg[0].
    // The NIFTY breach uses `strat.spot_adjust`; the Midcap breach uses its OWN
    // config `aux.midcap_spot_adjust` on the Midcap index (EOD: separate
    // midcap_spot_adjustment, earliest of NIFTY-vs-Midcap wins, engine_rust.py
    // :2675-2726). Either may be active independently. Applies to ALL trade types:
    // the scan window is leg[0]'s entry→scheduled-exit under the active plan
    // (Positional = DTE window; Intraday = same day; BTST = entry→next day).
    let nifty_adj = strat.spot_adjust.as_ref();
    let midcap_adj = aux.midcap_spot_adjust.as_ref();
    let spot_cap = if nifty_adj.is_none() && midcap_adj.is_none() {
        None
    } else {
        (|| {
            let l0 = &strat.legs[0];
            let (ed, eb, xd, xb) = leg0_window(
                store, strat, l0, cycle, entry_override, entry_bar_override, exit_plan, false,
            )?;
            let nifty_cap = nifty_adj.and_then(|adj| {
                let espot = store.day(ed)?.spot_bar(eb)?[3] as i64;
                compute_spot_cap(store, espot, ed, eb, xd, xb, adj)
            });
            let midcap_cap = midcap_adj.and_then(|adj| {
                let ms = aux.midcap100.as_ref()?;
                let mspot = ms.day(ed)?.spot_bar(eb)?[3] as i64;
                compute_spot_cap(ms, mspot, ed, eb, xd, xb, adj)
            });
            // Earliest breach wins; ties go to NIFTY (EOD `nifty_trig <= midcap_trig`).
            // Carry which index won so the exit is tagged SPOT ADJ vs MIDCAP SPOT ADJ.
            match (nifty_cap, midcap_cap) {
                (Some(a), Some(b)) => {
                    if a <= b { Some((a, ExitReason::SpotAdjust)) } else { Some((b, ExitReason::MidcapSpotAdjust)) }
                }
                (Some(a), None) => Some((a, ExitReason::SpotAdjust)),
                (None, Some(b)) => Some((b, ExitReason::MidcapSpotAdjust)),
                (None, None) => None,
            }
        })()
    };

    match &strat.overall {
        Some(ov) => price_trade_overall(store, strat, ov, aux, cycle, trade_id, entry_override, entry_bar_override, exit_plan),
        None => {
            let mut rows = Vec::with_capacity(strat.legs.len());
            for (li, leg) in strat.legs.iter().enumerate() {
                let id = li as u32 + 1;
                let priced = match leg.segment {
                    Segment::Options => price_leg(store, strat, leg, id, trade_id, cycle, entry_override, entry_bar_override, fixed_strikes, exit_plan),
                    Segment::Futures => aux
                        .futures
                        .as_ref()
                        .and_then(|fs| price_underlying_leg(store, fs, strat, leg, id, trade_id, cycle, entry_override, entry_bar_override, exit_plan))
                        .map(|r| vec![r]),
                    Segment::Midcap100 => aux
                        .midcap100
                        .as_ref()
                        .and_then(|ms| price_underlying_leg(store, ms, strat, leg, id, trade_id, cycle, entry_override, entry_bar_override, exit_plan))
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
            if let Some((c, cap_reason)) = spot_cap {
                truncate_to_cap(&mut rows, c, store, strat, cap_reason);
                // Spot-adjustment re-entry: re-enter fresh same-bar, keep the
                // original scheduled exit, cascade within the cycle. Runs if EITHER
                // the NIFTY or the Midcap spot-adj requests re-entry; the depth cap
                // (`max_reentries`; None = unlimited) is the max of both configs,
                // with a hard 5000 safety guard. Per-cycle (resets each rollover).
                let want_reentry = nifty_adj.map_or(false, |a| a.reentry)
                    || midcap_adj.map_or(false, |a| a.reentry);
                {
                    if want_reentry {
                        let max_re = [
                            nifty_adj.map(|a| a.max_reentries.unwrap_or(u32::MAX)),
                            midcap_adj.map(|a| a.max_reentries.unwrap_or(u32::MAX)),
                        ]
                        .into_iter()
                        .flatten()
                        .max()
                        .unwrap_or(0)
                        .min(5000);
                        let l0 = &strat.legs[0];
                        // Scheduled boundary of leg[0] — the re-entry chain must carry
                        // the position through to here (then ROLLOVER / TIME). Under
                        // Intraday/BTST this is the same-day / next-day exit.
                        let boundary = leg0_window(
                            store, strat, l0, cycle, entry_override, entry_bar_override, exit_plan, true,
                        )
                        .map(|(_ed, _eb, xd, xb)| (xd, xb));
                        // Re-enter at the SAME minute the trade was capped (user:
                        // "same time it exited it should re-enter"), not the next bar.
                        let mut seg_start = Some((c.0, c.1));
                        let mut depth = 0;
                        let mut guard = 0u32;
                        while let Some((sd, sb)) = seg_start {
                            guard += 1;
                            if depth >= max_re || guard > 6000 {
                                break;
                            }
                            // At/past the scheduled boundary → nothing left to re-enter
                            // (>= so a same-minute re-entry exactly at square-off, which
                            // would be a zero-duration segment, is skipped).
                            if let Some((bd, bb)) = boundary {
                                if (sd, sb) >= (bd, bb) {
                                    break;
                                }
                            }
                            let mut seg = match price_legs_segment(store, strat, cycle, trade_id, sd, sb, exit_plan, boundary) {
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
                            // Breach within this segment from leg[0]'s entry spot at
                            // (sd,sb) — earliest of the NIFTY breach (NIFTY index, own
                            // config) and the Midcap breach (Midcap index, own config).
                            let cap2 = (|| {
                                let (xd, xb) = boundary?;
                                let n = nifty_adj.and_then(|adj| {
                                    let espot = store.day(sd)?.spot_bar(sb)?[3] as i64;
                                    compute_spot_cap(store, espot, sd, sb, xd, xb, adj)
                                });
                                let m = midcap_adj.and_then(|adj| {
                                    let ms = aux.midcap100.as_ref()?;
                                    let mspot = ms.day(sd)?.spot_bar(sb)?[3] as i64;
                                    compute_spot_cap(ms, mspot, sd, sb, xd, xb, adj)
                                });
                                match (n, m) {
                                    (Some(a), Some(b)) => {
                                        if a <= b { Some((a, ExitReason::SpotAdjust)) } else { Some((b, ExitReason::MidcapSpotAdjust)) }
                                    }
                                    (Some(a), None) => Some((a, ExitReason::SpotAdjust)),
                                    (None, Some(b)) => Some((b, ExitReason::MidcapSpotAdjust)),
                                    (None, None) => None,
                                }
                            })();
                            match cap2 {
                                Some((c2, cap2_reason)) => {
                                    truncate_to_cap(&mut seg, c2, store, strat, cap2_reason);
                                    rows.append(&mut seg);
                                    // Next cascade segment opens at the cap minute itself.
                                    seg_start = Some((c2.0, c2.1));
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
#[allow(clippy::too_many_arguments)]
fn price_legs_segment(
    store: &DataStore,
    strat: &Strategy,
    cycle: NaiveDate,
    trade_id: u32,
    ed: NaiveDate,
    eb: u16,
    exit_plan: ExitPlan,
    boundary: Option<(NaiveDate, u16)>,
) -> Option<Vec<TradeLegRow>> {
    let cal = store.expiries();
    let trading = store.trading();
    let mut rows = Vec::with_capacity(strat.legs.len());
    for (li, leg) in strat.legs.iter().enumerate() {
        if leg.segment != Segment::Options {
            return None; // cascade re-entry is options-only
        }
        let (expiry, exit_day, exit_bar, rc) = match exit_plan {
            ExitPlan::Dte => {
                // NEXT_* trade one expiry beyond the exit anchor; plain weekly/monthly use it.
                let (exit_anchor, rc) =
                    rolled_expiry(store, strat, leg, leg_traded_expiry(cal, cycle, leg.expiry)?);
                let exit_day = trading.trading_day_before(exit_anchor, leg.exit.days_before_expiry)?;
                let exit_bar = leg.exit.bar()?;
                let expiry = traded_contract_expiry(cal, exit_anchor, leg.expiry)?;
                (expiry, exit_day, exit_bar, rc)
            }
            // Intraday/BTST: all legs exit at the trade's fixed boundary (same-day
            // for Intraday, next trading day for BTST); the contract must be alive
            // on that exit day, so anchor the expiry there (mirrors plan_leg_exit).
            _ => {
                let (bd, bb) = boundary?;
                let expiry = intraday_expiry(cal, bd, leg.expiry)?;
                (expiry, bd, bb, 0)
            }
        };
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
        // Re-enter at the SAME minute the leg exited (not the next bar); the guard
        // ex_bar < exit_bar keeps it strictly before square-off so we never spawn a
        // zero-duration segment. price_one scans the new segment's stop from
        // entry_bar+1, so the next exit is always later → no infinite loop.
        if used < max_re && is_stop && ex_bar < exit_bar {
            entry_bar = ex_bar;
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
            result.skips.push(SkipInfo { trade_id, entry_date: day, reason: take_skip_reason() });
            trade_id -= 1;
            result.skipped += 1;
        }
    }
    Ok(result)
}

/// Walk from `strike` toward the ATM strike until a contract with a bar at this
/// minute exists (zero-contracts/illiquid shift). Returns the tradeable strike
/// and its entry close, or `None` if nothing tradeable up to ATM.
/// Contract bar at `target`, else the nearest EARLIER real bar (carry-forward the
/// last trade), else the nearest later bar. The source minute CSVs carry a padded
/// row (`PaddingFlag=1`) for every minute an illiquid strike didn't trade, but the
/// migration drops those rows (csvio padding filter), leaving snapshot gaps at
/// exactly those minutes. Carrying the last real bar forward reproduces that
/// padding at query time, so a scheduled fill lands on the strike's last traded
/// price instead of dropping the whole trade (EOD never hit this — it prices off
/// the single daily close).
fn contract_bar_asof(
    snap: &SnapshotReader,
    exp_days: i32,
    strike: i64,
    opt: OptType,
    target: u16,
) -> Option<idata::snapshot::Bar> {
    if let Some(b) = snap.contract_bar(exp_days, strike, opt, target) {
        return Some(b);
    }
    for b in (0..target).rev() {
        if let Some(bar) = snap.contract_bar(exp_days, strike, opt, b) {
            return Some(bar);
        }
    }
    for b in (target + 1)..BARS_PER_DAY {
        if let Some(bar) = snap.contract_bar(exp_days, strike, opt, b) {
            return Some(bar);
        }
    }
    None
}

/// Spot close (×100) at `target`, carrying forward the last real spot bar when
/// the scheduled minute is missing (same padding-drop reason as options).
fn spot_bar_asof(snap: &SnapshotReader, target: u16) -> Option<i64> {
    if let Some(s) = snap.spot_bar(target) {
        return Some(s[3] as i64);
    }
    for b in (0..target).rev() {
        if let Some(s) = snap.spot_bar(b) {
            return Some(s[3] as i64);
        }
    }
    for b in (target + 1)..BARS_PER_DAY {
        if let Some(s) = snap.spot_bar(b) {
            return Some(s[3] as i64);
        }
    }
    None
}

/// How far past ATM the liquidity walk may travel before giving up (grid steps).
/// 8 steps ≈ 400–800 pts on NIFTY's 50/100 grid — enough to clear a dead strike
/// or two, far short of the deep-OTM tail where a fill would misrepresent the leg.
const MAX_SHIFT_STEPS: i32 = 8;

fn shift_to_tradeable(
    snap: &SnapshotReader,
    exp_days: i32,
    bar: u16,
    opt: OptType,
    strike: i64,
    spot_x100: i64,
) -> Option<(i64, i64)> {
    let strikes = snap.strikes_for(exp_days);
    // Start from the fixed strike if it's listed; otherwise (e.g. a fixed monthly
    // strike that drifted far from spot on a sharp move and is no longer in the
    // chain) start from the nearest LISTED strike to it, then walk toward ATM.
    // This takes the trade at the closest available strike instead of dropping
    // the whole week — matching this fn's shift-to-tradeable intent.
    let si = match strikes.iter().position(|s| *s == strike) {
        Some(i) => i,
        None => nearest_idx(strikes, strike)?,
    };
    let ai = nearest_idx(strikes, spot_x100)?;
    let step: i32 = if si <= ai { 1 } else { -1 };
    let mut i = si as i32;
    loop {
        let s = strikes[i as usize];
        // asof: a strike is tradeable if it has ANY bar that day; carry the last
        // real trade forward to the scheduled minute (padding the migration drops).
        if let Some(b) = contract_bar_asof(snap, exp_days, s, opt, bar) {
            return Some((s, b.close as i64));
        }
        if i == ai as i32 {
            break;
        }
        i += step;
    }
    // ATM itself never ticked, so there is nothing left to walk toward. Continue
    // to the OTM side, which is where index-option liquidity actually lives —
    // deep ITM contracts routinely go a whole day without a single trade (that is
    // WHY the ATM strike is dead here). OTM is up for calls, down for puts.
    let otm: i32 = match opt {
        OptType::Ce => 1,
        OptType::Pe => -1,
    };
    // Bounded walk. Far-OTM strikes are often liquid (weeklies routinely trade
    // 10000+ calls while the ATM sits at 8750), so an UNBOUNDED search would
    // happily fill an ATM leg at a strike 1500 points away — a fill that is
    // technically "real" but economically nothing like the trade requested. Cap
    // the shift; past it, treat the leg as untakeable and skip.
    let mut j = ai as i32 + otm;
    let mut steps = 0;
    while j >= 0 && (j as usize) < strikes.len() && steps < MAX_SHIFT_STEPS {
        let s = strikes[j as usize];
        if let Some(b) = contract_bar_asof(snap, exp_days, s, opt, bar) {
            return Some((s, b.close as i64));
        }
        j += otm;
        steps += 1;
    }
    None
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

/// The next trading day strictly after `day`, or `None` past the last day.
fn next_trading_day(store: &DataStore, day: NaiveDate) -> Option<NaiveDate> {
    let days = store.trading().days();
    let i = days.binary_search(&day).ok()?;
    days.get(i + 1).copied()
}

/// Black-Scholes params for delta strike selection, with the documented
/// defaults (risk-free 6.5%, dividend 0).
fn bs_params_of(strat: &Strategy) -> crate::bs::BsParams {
    crate::bs::BsParams {
        r: strat.risk_free_rate.unwrap_or(0.065),
        q: strat.dividend_yield.unwrap_or(0.0),
    }
}

/// How a trade's exit day/bar is scheduled. Positional (`Dte`) anchors the exit
/// to expiry by DTE and honours rollover; Intraday (`SameDay`) exits the same
/// day at the leg's exit minute; BTST (`NextDay`) exits the next trading day at
/// `restart_bar` (AlgoTest "delayed restart") or the leg's exit minute.
#[derive(Clone, Copy)]
enum ExitPlan {
    Dte,
    SameDay,
    NextDay { restart_bar: Option<u16> },
}

/// Resolve `(traded contract expiry, exit_day, exit_bar, roll_count)` for a leg
/// given its computed entry day and the exit plan. `Dte` uses DTE + rollover
/// (entry_day is ignored — the schedule anchors to `cycle`); `SameDay`/`NextDay`
/// use the nearest expiry of the leg's type and never roll.
fn plan_leg_exit(
    store: &DataStore,
    strat: &Strategy,
    leg: &Leg,
    cycle: NaiveDate,
    entry_day: NaiveDate,
    exit_plan: ExitPlan,
) -> Option<(NaiveDate, NaiveDate, u16, u32)> {
    match exit_plan {
        ExitPlan::Dte => {
            // Synchronized weekly roll: `cycle` is the shared weekly boundary; all
            // legs exit there and hold their own tenor's contract relative to it.
            if strat.sync_weekly_roll {
                let exit_day = store
                    .trading()
                    .trading_day_before(cycle, leg.exit.days_before_expiry)?;
                let expiry =
                    sync_contract_expiry(store.expiries(), cycle, leg.expiry, strat.monthly_expiry_shift)?;
                return Some((expiry, exit_day, leg.exit.bar()?, 0));
            }
            let (exit_anchor, roll_count) = rolled_expiry(
                store,
                strat,
                leg,
                leg_traded_expiry(store.expiries(), cycle, leg.expiry)?,
            );
            let exit_day = store
                .trading()
                .trading_day_before(exit_anchor, leg.exit.days_before_expiry)?;
            let expiry = traded_contract_expiry(store.expiries(), exit_anchor, leg.expiry)?;
            let exit_bar = leg.exit.bar()?;
            Some((expiry, exit_day, exit_bar, roll_count))
        }
        ExitPlan::SameDay => {
            let expiry = intraday_expiry(store.expiries(), entry_day, leg.expiry)?;
            Some((expiry, entry_day, leg.exit.bar()?, 0))
        }
        ExitPlan::NextDay { restart_bar } => {
            // BTST holds overnight → the contract must still be alive on the exit
            // day. Anchor the expiry on exit_day (not entry_day), so an entry ON
            // expiry day rolls into the NEXT contract instead of being dropped —
            // matching AlgoTest, which keeps trading BTST through expiry days.
            let exit_day = next_trading_day(store, entry_day)?;
            let expiry = intraday_expiry(store.expiries(), exit_day, leg.expiry)?;
            let exit_bar = match restart_bar {
                Some(b) => b,
                None => leg.exit.bar()?,
            };
            Some((expiry, exit_day, exit_bar, 0))
        }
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
    exit_plan: ExitPlan,
) -> Option<Vec<TradeLegRow>> {
    let trading = store.trading();
    // Entry first (the daily Intraday/BTST paths always supply an override; the
    // positional path derives it from the entry anchor + DTE).
    let mut entry_day = match entry_override {
        Some(d) => d,
        None => {
            // Entry anchors to the CURRENT expiry (next-type legs).
            let entry_anchor = entry_anchor_expiry(store.expiries(), cycle, leg.expiry)?;
            trading.trading_day_before(entry_anchor, leg.entry.days_before_expiry)?
        }
    };
    // Rolled re-entry opens at the prior trade's exit minute when supplied; the
    // leg-internal re-entry loop overwrites this for SL/target re-entries.
    let mut entry_bar = match entry_bar_override {
        Some(b) => b,
        None => leg.entry.bar()?,
    };
    // Exit schedule per the trade type (Positional DTE+rollover / Intraday same
    // day / BTST next day). NEXT_WEEKLY/NEXT_MONTHLY trade one expiry beyond the
    // exit anchor; plain weekly/monthly trade the anchor itself.
    let (expiry, exit_day, exit_bar, roll_count) =
        plan_leg_exit(store, strat, leg, cycle, entry_day, exit_plan)?;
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
    // Sync weekly roll: a MONTHLY leg keeps a fixed strike across its weekly
    // re-entries; the scheduler clears the cache when the traded contract shifts to
    // the next monthly expiry, so we reuse/cache the strike exactly like
    // rollover-fixed. Weekly legs and non-sync modes are unaffected.
    let contract_fixed = strat.sync_weekly_roll
        && matches!(leg.expiry, ExpiryType::Monthly | ExpiryType::NextMonthly);
    let use_cache = roll_fixed || contract_fixed;
    let cached_fixed = if use_cache { fixed_strikes.get(idx).copied().flatten() } else { None };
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
        if first && use_cache && cached_fixed.is_none() {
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

        // Re-entry bar: ASAP/LAZY re-enter at the SAME minute the segment exited
        // (user: "same time it exited it should re-enter"), only when that minute
        // is strictly before the scheduled square-off so a stop at square-off does
        // not spawn a zero-duration segment; MOMENTUM still waits for price to
        // re-cross the exit level.
        let next = if mode.is_momentum() {
            momentum_reentry(store, to_days(expiry), row_strike, row_opt, exit_level, ex_day, ex_bar, exit_day, exit_bar)
        } else if (ex_day, ex_bar) < (exit_day, exit_bar) {
            Some((ex_day, ex_bar))
        } else {
            None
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

/// Wait & Trade: scan bars strictly after the scheduled entry for the first at
/// which the resolved strike's premium has moved by the configured amount from
/// the scheduled-minute reference (`ref_px_x100`). Returns the fill
/// `(day, bar, spot_x100, close_x100)`, or `None` if the move never occurs
/// before the exit window (leg not taken). Premium bases only (`Pct`/`Points`);
/// underlying bases are unsupported and yield `None`.
#[allow(clippy::too_many_arguments)]
fn wait_and_trade(
    store: &DataStore,
    exp_days: i32,
    strike: i64,
    opt: OptType,
    ref_px_x100: i64,
    w: crate::strategy::WaitTrade,
    from_day: NaiveDate,
    from_bar: u16,
    to_day: NaiveDate,
    to_bar: u16,
) -> Option<(NaiveDate, u16, i64, i64)> {
    use crate::strategy::StopBasis;
    let target_x100 = match w.basis {
        StopBasis::Pct => {
            let f = 1.0 + if w.rise { w.value } else { -w.value } / 100.0;
            (ref_px_x100 as f64 * f).round() as i64
        }
        StopBasis::Points => {
            let d = (w.value * 100.0).round() as i64;
            if w.rise { ref_px_x100 + d } else { ref_px_x100 - d }
        }
        // Underlying-based wait is not supported.
        StopBasis::UnderlyingPts | StopBasis::UnderlyingPct => return None,
    };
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
            if let Some(b) = snap.contract_bar(exp_days, strike, opt, bar) {
                let c = b.close as i64;
                let hit = if w.rise { c >= target_x100 } else { c <= target_x100 };
                if hit {
                    let spot = snap.spot_bar(bar).map(|s| s[3] as i64).unwrap_or(0);
                    return Some((*day, bar, spot, c));
                }
            }
        }
    }
    None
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
    // Leg tag reused in every skip message for this leg.
    let tag = format!("leg {} {} {:?}", leg_id, opt_tag(leg.opt_type), leg.expiry);
    let entry_snap = store
        .day(entry_day)
        .or_else(|| note_skip(format!("{tag}: no market-data snapshot on {entry_day} (holiday / no feed)")))?;
    let exp_days = to_days(expiry);
    let sched_spot = spot_bar_asof(entry_snap.as_ref(), entry_bar)
        .or_else(|| note_skip(format!("{tag}: no spot price at entry minute on {entry_day}")))?;
    let bs_params = bs_params_of(strat);

    let want_strike = match forced_strike {
        Some(s) => s,
        None => resolve_strike(entry_snap.as_ref(), exp_days, entry_bar, sched_spot, leg.opt_type, leg.strike, (leg.strike_gap * 100.0).round() as i64, leg.strike_buffer, bs_params)
            .or_else(|| note_skip(format!("{tag}: cannot resolve strike (empty option chain for expiry {expiry}) on {entry_day}")))?,
    };
    // The wanted strike may not have traded a single minute that day (deep-ITM
    // contracts routinely don't). Shift to one that actually quotes. If nothing in
    // the chain quotes, the leg is untakeable and the trade is skipped: this is a
    // MINUTE engine, so every fill must be a price that really printed on the
    // tape. Never substitute an end-of-day close/settlement mark — you cannot get
    // filled at 15:15 on a number derived after the session.
    let (strike, sched_raw) =
        shift_to_tradeable(entry_snap.as_ref(), exp_days, entry_bar, leg.opt_type, want_strike, sched_spot)
            .or_else(|| note_skip(format!(
                "{tag}: no minute liquidity within {} strikes of ATM near {} (expiry {}) on {} — no contract quoted",
                MAX_SHIFT_STEPS, want_strike / 100, expiry, entry_day
            )))?;
    // Record WHY the strike moved when the traded strike differs from the one we
    // wanted, so the tradesheet shows a "Strike Shift Reason" instead of moving
    // silently.
    let strike_shift = (strike != want_strike).then(|| {
        let dir = if strike > want_strike { "up" } else { "down" };
        format!("no liquidity at {}, shifted {} to {}", want_strike / 100, dir, strike / 100)
    });

    // Wait & Trade: keep the resolved strike but delay the fill until its premium
    // moves by the configured amount. If the move never occurs before the exit
    // window, the leg is not taken (`?` → None). Non-wait legs fill immediately.
    let (entry_day, entry_bar, entry_spot, raw_entry) = match leg.wait_trade {
        Some(w) => wait_and_trade(
            store, exp_days, strike, leg.opt_type, sched_raw, w, entry_day, entry_bar, exit_day,
            exit_bar,
        )
        .or_else(|| note_skip(format!("{tag}: wait&trade premium target never met before exit on {entry_day}")))?,
        None => (entry_day, entry_bar, sched_spot, sched_raw),
    };
    let entry_px = apply_slippage(raw_entry, leg.side, true, strat.slippage_pct);

    let scheduled_close = store
        .day(exit_day)
        .and_then(|s| contract_bar_asof(s.as_ref(), exp_days, strike, leg.opt_type, exit_bar))
        .map(|b| b.close as i64);

    let outcome = scan_exit(
        store, exp_days, strike, leg.opt_type, leg.side, entry_px, entry_spot, entry_day, entry_bar,
        exit_day, exit_bar, &leg.stop, scheduled_close,
    )
    .or_else(|| note_skip(format!("{tag}: no exit price for strike {} on {exit_day}", strike / 100)))?;

    let exit_px = apply_slippage(outcome.raw_px_x100, leg.side, false, strat.slippage_pct);
    let net = (match leg.side {
        PosSide::Sell => entry_px - exit_px,
        PosSide::Buy => exit_px - entry_px,
    }) * leg.lots as i64;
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
        lots: leg.lots as i64,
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
        strike_shift,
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
    exit_plan: ExitPlan,
) -> Option<TradeLegRow> {
    let entry_day = match entry_override {
        Some(d) => d,
        None => {
            let entry_anchor = entry_anchor_expiry(main.expiries(), cycle, leg.expiry)?;
            main.trading().trading_day_before(entry_anchor, leg.entry.days_before_expiry)?
        }
    };
    let entry_bar = entry_bar_override.unwrap_or(leg.entry.bar()?);
    // Underlying legs price off their expiry window; Intraday/BTST override the
    // exit day. Dte keeps the original (rollover-free) underlying schedule.
    let (expiry, exit_day, exit_bar) = match exit_plan {
        ExitPlan::Dte => {
            let expiry = leg_traded_expiry(main.expiries(), cycle, leg.expiry)?;
            let exit_day = main.trading().trading_day_before(expiry, leg.exit.days_before_expiry)?;
            (expiry, exit_day, leg.exit.bar()?)
        }
        ExitPlan::SameDay => {
            let expiry = intraday_expiry(main.expiries(), entry_day, leg.expiry)?;
            (expiry, entry_day, leg.exit.bar()?)
        }
        ExitPlan::NextDay { restart_bar } => {
            // BTST overnight → anchor expiry on exit_day so an expiry-day entry
            // rolls into the next live contract (AlgoTest parity).
            let exit_day = next_trading_day(main, entry_day)?;
            let expiry = intraday_expiry(main.expiries(), exit_day, leg.expiry)?;
            let exit_bar = match restart_bar {
                Some(b) => b,
                None => leg.exit.bar()?,
            };
            (expiry, exit_day, exit_bar)
        }
    };
    if exit_day < entry_day {
        return None;
    }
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
    net *= leg.lots as i64;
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
        lots: leg.lots as i64,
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
        strike_shift: None,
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
    lots: i64,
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
#[allow(clippy::too_many_arguments)]
fn price_trade_overall(
    store: &DataStore,
    strat: &Strategy,
    ov: &OverallStop,
    aux: &AuxStores,
    cycle: NaiveDate,
    trade_id: u32,
    entry_override: Option<NaiveDate>,
    entry_bar_override: Option<u16>,
    exit_plan: ExitPlan,
) -> Option<Vec<TradeLegRow>> {
    let trading = store.trading();
    let cal = store.expiries();
    let bs_params = bs_params_of(strat);
    let nifty_adj = strat.spot_adjust.as_ref();
    let midcap_adj = aux.midcap_spot_adjust.as_ref();

    // Resolve one segment's leg contexts: fresh strikes at the entry, all legs
    // exiting at the shared boundary. `forced_entry=None` = the initial segment
    // (per-leg scheduled entry); `Some` = a spot-adjust re-entry at the breach
    // minute. `boundary=None` derives the exit from plan_leg_exit; `Some` pins the
    // fixed trade boundary so daily (Intraday/BTST) re-entries don't overshoot to
    // day+2. Re-entry rows carry the breach minute as entry + NAV-node index `seg`.
    let build_ctxs = |forced_entry: Option<(NaiveDate, u16)>,
                      boundary: Option<(NaiveDate, u16)>,
                      seg: u32|
     -> Option<Vec<LegCtx>> {
        let mut ctxs: Vec<LegCtx> = Vec::with_capacity(strat.legs.len());
        for (li, leg) in strat.legs.iter().enumerate() {
            let (entry_day, entry_bar) = match forced_entry {
                Some((d, b)) => (d, b),
                None => {
                    let ed = match entry_override {
                        Some(d) => d,
                        None => {
                            let anchor = entry_anchor_expiry(cal, cycle, leg.expiry)?;
                            trading.trading_day_before(anchor, leg.entry.days_before_expiry)?
                        }
                    };
                    (ed, entry_bar_override.unwrap_or(leg.entry.bar()?))
                }
            };
            let (expiry, exit_day, exit_bar) = match (exit_plan, boundary) {
                // Daily-plan re-entry: hold the fixed boundary; contract alive there.
                (ExitPlan::SameDay, Some((bd, bb))) | (ExitPlan::NextDay { .. }, Some((bd, bb))) => {
                    (intraday_expiry(cal, bd, leg.expiry)?, bd, bb)
                }
                // Initial segment (any plan) or Dte re-entry (cycle-anchored = fixed).
                _ => {
                    let (e, xd, xb, _rc) = plan_leg_exit(store, strat, leg, cycle, entry_day, exit_plan)?;
                    (e, xd, xb)
                }
            };
            if exit_day < entry_day {
                return None;
            }
            let snap = store.day(entry_day)?;
            let exp_days = to_days(expiry);
            let entry_spot = snap.spot_bar(entry_bar)?[3] as i64;
            let strike = resolve_strike(
                snap.as_ref(), exp_days, entry_bar, entry_spot, leg.opt_type, leg.strike,
                (leg.strike_gap * 100.0).round() as i64, leg.strike_buffer, bs_params,
            )?;
            let raw_entry = snap.contract_bar(exp_days, strike, leg.opt_type, entry_bar)?.close as i64;
            let entry_px = apply_slippage(raw_entry, leg.side, true, strat.slippage_pct);
            let entry_minute = if seg == 0 {
                leg.entry.minute_of_day
            } else {
                idata::types::SESSION_START_MIN + entry_bar
            };
            ctxs.push(LegCtx {
                leg_id: li as u32 + 1,
                exp_days,
                expiry,
                strike,
                opt: leg.opt_type,
                side: leg.side,
                qty: leg.lots as i64 * strat.lot_size,
                lots: leg.lots as i64,
                entry_minute,
                entry_px,
                raw_entry,
                entry_spot,
                entry_day,
                entry_bar,
                exit_day,
                exit_bar,
            });
        }
        Some(ctxs)
    };

    // Initial segment (fresh strikes at the scheduled entry).
    let mut ctxs = build_ctxs(None, None, 0)?;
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
    // Fixed trade boundary — shared by every cascade segment.
    let boundary = (x0d, x0b);
    // Spot-adjust re-entry allowance (mirrors the per-leg path): cascade only if a
    // configured index requests reentry; depth = max of the two configs, hard-capped.
    let want_reentry = nifty_adj.map_or(false, |a| a.reentry) || midcap_adj.map_or(false, |a| a.reentry);
    let max_re = if want_reentry {
        [
            nifty_adj.map(|a| a.max_reentries.unwrap_or(u32::MAX)),
            midcap_adj.map(|a| a.max_reentries.unwrap_or(u32::MAX)),
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(0)
        .min(5000)
    } else {
        0
    };
    let days = trading.days();
    let bxd_i = days.binary_search(&x0d).ok()?;

    let mut all_rows: Vec<TradeLegRow> = Vec::new();
    let mut depth = 0u32;
    let mut guard = 0u32;
    loop {
        guard += 1;
        if guard > 6000 {
            break;
        }
        let sed = ctxs[0].entry_day;
        let seb = ctxs[0].entry_bar;

        // Per-segment thresholds — the combined MTM is measured from THIS segment's
        // entry and resets on each spot-adjust re-entry (open-position MTM, as EOD).
        // POINTS × lots (matches tradesheet net_pnl; AlgoTest triggers on that P&L).
        let total_prem: f64 = ctxs.iter().map(|c| c.entry_px as f64 / 100.0 * c.lots as f64).sum();
        let entry_spot0 = ctxs[0].entry_spot;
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

        // Earliest spot-adjust breach in this segment (NIFTY vs Midcap, own configs).
        // Detected regardless of reentry (spot-adj still truncates when reentry off).
        let seg_spot: Option<((NaiveDate, u16), ExitReason)> = {
            let nb = nifty_adj.and_then(|adj| {
                let espot = store.day(sed)?.spot_bar(seb)?[3] as i64;
                compute_spot_cap(store, espot, sed, seb, x0d, x0b, adj)
            });
            let mb = midcap_adj.and_then(|adj| {
                let ms = aux.midcap100.as_ref()?;
                let mspot = ms.day(sed)?.spot_bar(seb)?[3] as i64;
                compute_spot_cap(ms, mspot, sed, seb, x0d, x0b, adj)
            });
            match (nb, mb) {
                (Some(a), Some(b)) => Some(if a <= b {
                    (a, ExitReason::SpotAdjust)
                } else {
                    (b, ExitReason::MidcapSpotAdjust)
                }),
                (Some(a), None) => Some((a, ExitReason::SpotAdjust)),
                (None, Some(b)) => Some((b, ExitReason::MidcapSpotAdjust)),
                (None, None) => None,
            }
        };

        let mut last_close: Vec<i64> = ctxs.iter().map(|c| c.raw_entry).collect();
        let mut mh: Vec<i64> = vec![i64::MIN; ctxs.len()];
        let mut ml: Vec<i64> = vec![i64::MAX; ctxs.len()];
        let i0 = days.binary_search(&sed).ok()?;
        let mut exit_day = x0d;
        let mut exit_bar = x0b;
        let mut reason = ExitReason::Time;
        let mut do_reenter = false;

        'scan: for (di, day) in days.iter().enumerate().take(bxd_i + 1).skip(i0) {
            let snap = match store.day(*day) {
                Some(s) => s,
                None => continue,
            };
            let start = if di == i0 { seb + 1 } else { 0 };
            let end = if di == bxd_i { x0b } else { BARS_PER_DAY - 1 };
            for bar in start..=end {
                for (k, c) in ctxs.iter().enumerate() {
                    if let Some(b) = snap.contract_bar(c.exp_days, c.strike, c.opt, bar) {
                        last_close[k] = b.close as i64;
                        mh[k] = mh[k].max(b.high as i64);
                        ml[k] = ml[k].min(b.low as i64);
                    }
                }
                let combined: f64 = ctxs
                    .iter()
                    .enumerate()
                    .map(|(k, c)| {
                        let pnl = match c.side {
                            PosSide::Sell => c.entry_px - last_close[k],
                            PosSide::Buy => last_close[k] - c.entry_px,
                        };
                        pnl as f64 / 100.0 * c.lots as f64
                    })
                    .sum();
                let spot_move = snap.spot_bar(bar).map(|s| (s[3] as i64 - entry_spot0) as f64);

                // Overall SL/target checked first (a risk stop wins a same-minute tie).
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
                // Otherwise a spot-adjust breach this minute squares off + re-centers.
                if let Some((scm, sr)) = seg_spot {
                    if (*day, bar) == scm {
                        reason = sr;
                        exit_day = *day;
                        exit_bar = bar;
                        do_reenter = true;
                        break 'scan;
                    }
                }
            }
        }

        let exit_spot = store
            .day(exit_day)
            .as_ref()
            .and_then(|s| s.spot_bar(exit_bar))
            .map(|s| s[3] as i64)
            .unwrap_or(0);
        for (k, c) in ctxs.iter().enumerate() {
            let raw_exit = last_close[k];
            let exit_px = apply_slippage(raw_exit, c.side, false, strat.slippage_pct);
            let net = (match c.side {
                PosSide::Sell => c.entry_px - exit_px,
                PosSide::Buy => exit_px - c.entry_px,
            }) * c.lots;
            let (mae_pct, mfe_pct) = compute_mae_mfe(
                c.side,
                c.entry_px,
                c.entry_spot,
                if mh[k] == i64::MIN { raw_exit } else { mh[k] },
                if ml[k] == i64::MAX { raw_exit } else { ml[k] },
                exit_px,
                reason,
            );
            all_rows.push(TradeLegRow {
                trade_id,
                leg_id: c.leg_id,
                entry_date: c.entry_day,
                exit_date: exit_day,
                expiry: c.expiry,
                opt: c.opt,
                side: c.side,
                strike_x100: c.strike,
                qty: c.qty,
                lots: c.lots,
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
                segment: depth,
                strike_shift: None,
            });
        }

        // Cascade: only a spot-adjust breach (not overall/TIME) re-enters — and only
        // strictly before the boundary, so no zero-duration segment is created.
        if do_reenter && depth < max_re && (exit_day, exit_bar) < (x0d, x0b) {
            match build_ctxs(Some((exit_day, exit_bar)), Some(boundary), depth + 1) {
                Some(c) if !c.is_empty() => {
                    ctxs = c;
                    depth += 1;
                    continue;
                }
                _ => break,
            }
        }
        break;
    }
    Some(all_rows)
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
            wait_trade: None,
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
        Strategy { symbol: "NIFTY".into(), lot_size: 75, slippage_pct: 0.0, legs: vec![leg], overall: None, filter: None, spot_adjust: None, rollover_min_days: None, rollover_reentry: false, square_off: Default::default(), rollover_strike_mode: Default::default(), trade_type: Default::default(), btst_restart_min: None, risk_free_rate: None, dividend_yield: None, sync_weekly_roll: false, monthly_expiry_shift: true }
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
    fn sync_weekly_roll_contract_selection() {
        // Real NSE Tuesday expiries Dec-2025 → Feb-2026 (last of each month = monthly).
        let cal = idata::ExpiryCalendar::new(vec![
            d(2025, 12, 2), d(2025, 12, 9), d(2025, 12, 16), d(2025, 12, 23), d(2025, 12, 30),
            d(2026, 1, 6), d(2026, 1, 13), d(2026, 1, 20), d(2026, 1, 27),
            d(2026, 2, 3), d(2026, 2, 10), d(2026, 2, 17), d(2026, 2, 24),
        ]);
        let w = ExpiryType::Weekly;
        let m = ExpiryType::Monthly;
        // Weekly leg always holds the boundary weekly itself.
        assert_eq!(sync_contract_expiry(&cal, d(2025, 12, 30), w, true), Some(d(2025, 12, 30)));
        // Non-expiry week: Shift == Continue (both hold the Dec monthly 30-Dec).
        assert_eq!(sync_contract_expiry(&cal, d(2025, 12, 23), m, true), Some(d(2025, 12, 30)));
        assert_eq!(sync_contract_expiry(&cal, d(2025, 12, 23), m, false), Some(d(2025, 12, 30)));
        // Dec expiry week (boundary 30-Dec == Dec monthly):
        //   Shift → pre-roll to Jan monthly (27-Jan); Continue → hold 30-Dec.
        assert_eq!(sync_contract_expiry(&cal, d(2025, 12, 30), m, true), Some(d(2026, 1, 27)));
        assert_eq!(sync_contract_expiry(&cal, d(2025, 12, 30), m, false), Some(d(2025, 12, 30)));
        // Jan expiry week (boundary 27-Jan == Jan monthly): Shift → Feb (24-Feb).
        assert_eq!(sync_contract_expiry(&cal, d(2026, 1, 27), m, true), Some(d(2026, 2, 24)));
        assert_eq!(sync_contract_expiry(&cal, d(2026, 1, 27), m, false), Some(d(2026, 1, 27)));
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
        x.set_spot(50, 2_300_000, 2_300_000, 2_300_000, 2_300_000); // re-entry at the SL bar (same minute)
        let ce = |o, h, l, c| Bar { open: o, high: h, low: l, close: c, volume: 1 };
        x.set_contract(exp, 2_300_000, OptType::Ce, 1, ce(10000, 10000, 10000, 10000)); // entry 100
        x.set_contract(exp, 2_300_000, OptType::Ce, 50, ce(12000, 16000, 11800, 10000)); // SL 150 hit; close 100 = same-minute re-entry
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
            strike_gap: 0.0, strike_buffer: None, wait_trade: None,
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
    fn segments_respect_rollover_reentry() {
        // Two weekly expiries: e1 = 2025-01-09, e2 = 2025-01-16. A segment spans
        // both. With rollover_reentry on, the segment's first trade should HOLD
        // the NEXT expiry's contract (e2) from entry, not e1's own contract, and
        // its scheduled exit should be relabelled Rollover (not Time).
        let root = tmp_root("seg_roll");
        let snap_dir = root.join("NIFTY/snapshots");
        std::fs::create_dir_all(&snap_dir).unwrap();
        let e1 = d(2025, 1, 9);
        let e2 = d(2025, 1, 16);
        let entry_day = d(2025, 1, 6);
        let exp2 = to_days(e2);

        let mut e = DaySnapshotBuilder::new("NIFTY", to_days(entry_day), BARS_PER_DAY, SESSION_START_MIN);
        e.set_spot(12, 2_301_000, 2_302_000, 2_300_000, 2_301_000);
        e.set_contract(exp2, 2_300_000, OptType::Ce, 12, Bar { open: 10000, high: 10100, low: 9900, close: 10000, volume: 100 });
        e.write(&snap_dir.join("2025-01-06.its2")).unwrap();

        let mut x = DaySnapshotBuilder::new("NIFTY", to_days(e2), BARS_PER_DAY, SESSION_START_MIN);
        x.set_spot(360, 2_310_000, 2_311_000, 2_309_000, 2_310_000);
        x.set_contract(exp2, 2_300_000, OptType::Ce, 360, Bar { open: 2100, high: 2200, low: 1900, close: 2000, volume: 1 });
        x.write(&snap_dir.join("2025-01-16.its2")).unwrap();

        std::fs::write(
            root.join("NIFTY/expiries.json"),
            serde_json::to_vec(&serde_json::json!({"0": e1.to_string(), "1": e2.to_string()})).unwrap(),
        )
        .unwrap();
        let store = DataStore::open(&root, "NIFTY").unwrap();

        let mut s = strat(leg_atm_sell_ce(StopSpec::default()));
        s.rollover_reentry = true;
        s.filter = Some(crate::strategy::EntryFilter {
            weekdays: vec![],
            allow_dates: vec![],
            block_dates: vec![],
            segments: vec![(entry_day, d(2025, 1, 20))],
        });
        let res = run_backtest(&store, &s, d(2025, 1, 1), d(2025, 1, 31)).unwrap();
        assert_eq!(res.rows.len(), 1);
        let r = &res.rows[0];
        assert_eq!(r.entry_date, entry_day);
        assert_eq!(r.exit_date, e2);
        assert_eq!(r.expiry, e2); // held the NEXT expiry's contract, not e1's
        assert_eq!(r.exit_reason, ExitReason::Rollover); // scheduled exit relabelled
        assert_eq!(r.net_pnl_x100, 8000); // 100 - 20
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

    /// Build a store spanning the given trading days, each with the supplied
    /// per-(bar, strike) CE bars against a single weekly expiry 2025-01-30.
    fn build_multi_day(
        tag: &str,
        days: &[NaiveDate],
        spot_bars: &[u16],
        ce: &[(u16, i64, Bar)], // (bar, strike_x100, bar-data), applied to every day
    ) -> (PathBuf, DataStore) {
        let root = tmp_root(tag);
        let snap_dir = root.join("NIFTY/snapshots");
        std::fs::create_dir_all(&snap_dir).unwrap();
        let exp = to_days(d(2025, 1, 30));
        for day in days {
            let mut b = DaySnapshotBuilder::new("NIFTY", to_days(*day), BARS_PER_DAY, SESSION_START_MIN);
            for sb in spot_bars {
                b.set_spot(*sb, 2_300_000, 2_300_000, 2_300_000, 2_300_000);
            }
            for (bar, strike, bd) in ce {
                b.set_contract(exp, *strike, OptType::Ce, *bar, *bd);
            }
            b.write(&snap_dir.join(format!("{day}.its2"))).unwrap();
        }
        std::fs::write(
            root.join("NIFTY/expiries.json"),
            serde_json::to_vec(&serde_json::json!({"0": "2025-01-30"})).unwrap(),
        )
        .unwrap();
        let store = DataStore::open(&root, "NIFTY").unwrap();
        (root, store)
    }

    #[test]
    fn intraday_one_trade_per_day_same_day_exit() {
        // Two trading days, each an independent same-day trade (entry 09:27 bar 12,
        // exit 15:15 bar 360). ATM CE 100 → 60.
        let entry = Bar { open: 10000, high: 10100, low: 9900, close: 10000, volume: 1 };
        let exit = Bar { open: 6100, high: 6200, low: 5900, close: 6000, volume: 1 };
        let (root, store) = build_multi_day(
            "intraday_daily",
            &[d(2025, 1, 27), d(2025, 1, 28)],
            &[12, 360],
            &[(12, 2_300_000, entry), (360, 2_300_000, exit)],
        );
        let mut s = strat(leg_atm_sell_ce(StopSpec::default()));
        s.trade_type = crate::strategy::TradeType::Intraday;
        let res = run_backtest(&store, &s, d(2025, 1, 1), d(2025, 1, 31)).unwrap();
        assert_eq!(res.rows.len(), 2, "one trade per eligible day");
        for r in &res.rows {
            assert_eq!(r.entry_date, r.exit_date, "same-day exit");
            assert_eq!(r.net_pnl_x100, 4000); // 100 - 60
        }
        assert_eq!(res.rows[0].entry_date, d(2025, 1, 27));
        assert_eq!(res.rows[1].entry_date, d(2025, 1, 28));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn btst_exits_next_trading_day_at_restart() {
        // Enter day 27 @ 09:27 (bar 12), exit day 28 at the delayed-restart minute
        // 09:16 (bar 1). Only one trade (day-28 entry has no next day).
        let entry = Bar { open: 10000, high: 10100, low: 9900, close: 10000, volume: 1 };
        let exit = Bar { open: 7000, high: 7100, low: 6900, close: 7000, volume: 1 };
        let (root, store) = build_multi_day(
            "btst_daily",
            &[d(2025, 1, 27), d(2025, 1, 28)],
            &[1, 12],
            &[(12, 2_300_000, entry), (1, 2_300_000, exit)],
        );
        let mut s = strat(leg_atm_sell_ce(StopSpec::default()));
        s.trade_type = crate::strategy::TradeType::Btst;
        s.btst_restart_min = Some(9 * 60 + 16); // 09:16 → bar 1
        let res = run_backtest(&store, &s, d(2025, 1, 1), d(2025, 1, 31)).unwrap();
        assert_eq!(res.rows.len(), 1);
        let r = &res.rows[0];
        assert_eq!(r.entry_date, d(2025, 1, 27));
        assert_eq!(r.exit_date, d(2025, 1, 28));
        assert_eq!(r.exit_minute, SESSION_START_MIN + 1); // 09:16
        assert_eq!(r.net_pnl_x100, 3000); // 100 - 70
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delta_strike_picks_atm_for_half() {
        // Spot 23000, a 3-strike CE chain; target |delta|=0.5 should pick the ATM
        // strike (ITM delta > 0.5, OTM delta < 0.5). ~3 calendar days to expiry.
        let mk = |c: i32| Bar { open: c, high: c + 100, low: c - 100, close: c, volume: 1 };
        let (root, store) = build_multi_day(
            "delta_atm",
            &[d(2025, 1, 27)],
            &[12, 360],
            &[
                (12, 2_295_000, mk(20000)), // ITM 200
                (12, 2_300_000, mk(12000)), // ATM 120
                (12, 2_305_000, mk(6000)),  // OTM 60
                (360, 2_295_000, mk(6000)),
                (360, 2_300_000, mk(6000)),
                (360, 2_305_000, mk(6000)),
            ],
        );
        let mut leg = leg_atm_sell_ce(StopSpec::default());
        leg.strike = StrikeMode::Delta { target: 0.5 };
        let mut s = strat(leg);
        s.trade_type = crate::strategy::TradeType::Intraday;
        let res = run_backtest(&store, &s, d(2025, 1, 1), d(2025, 1, 31)).unwrap();
        assert_eq!(res.rows.len(), 1);
        assert_eq!(res.rows[0].strike_x100, 2_300_000, "ATM is the ~0.5-delta strike");
        let _ = std::fs::remove_dir_all(&root);
    }
}
