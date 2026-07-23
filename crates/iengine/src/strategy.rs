//! Strategy specification (mirrors the EOD strategy_types surface).
//!
//! Timing model agreed with the user: DTE picks the *days* (EOD
//! `trading_day_before`), time-of-day picks the *minute* (e.g. entry 09:27,
//! exit 15:15). Fills use the 1-minute candle CLOSE (AlgoTest convention);
//! intraday SL/target (Phase 3) use candle H/L.

use idata::types::{session_bar_index, OptType, PosSide};
use serde::{Deserialize, Serialize};

/// Which expiry a leg trades (relative to the entry anchor).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExpiryType {
    Weekly,
    NextWeekly,
    Monthly,
    NextMonthly,
}

/// Strike selection. Phase 2 covers ATM-relative + pct-of-ATM; the
/// premium-based modes arrive in Phase 3.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum StrikeMode {
    Atm,
    /// `n` ladder steps out-of-the-money.
    Otm(u32),
    /// `n` ladder steps in-the-money.
    Itm(u32),
    /// Signed percent offset from spot, snapped to the nearest available strike.
    /// `dir`: +1 above spot, -1 below.
    PctOfAtm { pct: f64, dir: i8 },
    /// Strike whose premium is closest to `target` (rupees).
    ClosestPremium(f64),
    /// Strike with premium >= `target`, closest to it.
    PremiumGte(f64),
    /// Strike with premium <= `target`, closest to it.
    PremiumLte(f64),
    /// Strike with premium in `[lower, upper]`, closest to `upper`.
    PremiumRange { lower: f64, upper: f64 },
    /// Strike at ATM ± `mult * (ATM_CE + ATM_PE)` points. `dir`: +1/-1.
    StraddleWidth { mult: f64, dir: i8 },
    /// Strike whose premium is closest to `pct%` of the ATM straddle premium.
    AtmStraddlePremPct(f64),
    /// Strike with the minimum |CE − PE| premium difference (synthetic future).
    SyntheticFuture,
    /// Strike whose |Black-Scholes delta| is closest to `target` (0..1). The
    /// sign of delta is implied by the leg's opt_type (CE positive, PE negative),
    /// so only the magnitude target is configured.
    Delta { target: f64 },
}

/// Entry/exit timing: days-before-expiry + a clock minute-of-day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimingSpec {
    pub days_before_expiry: u32,
    pub minute_of_day: u16,
}

impl TimingSpec {
    /// Session bar index for the fill, if the minute is within the session.
    pub fn bar(&self) -> Option<u16> {
        session_bar_index(self.minute_of_day)
    }
}

/// Basis for a stop/target/trail level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StopBasis {
    /// Percent of entry premium (e.g. `50` = 50%).
    Pct,
    /// Absolute premium points.
    Points,
    /// Underlying (spot) movement in absolute points.
    UnderlyingPts,
    /// Underlying (spot) movement in percent.
    UnderlyingPct,
}

impl StopBasis {
    /// Whether this basis triggers off the underlying spot (not the premium).
    pub fn is_underlying(self) -> bool {
        matches!(self, StopBasis::UnderlyingPts | StopBasis::UnderlyingPct)
    }
}

/// A stop-loss or target level.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StopLevel {
    pub basis: StopBasis,
    pub value: f64,
}

/// Trailing stop: arm once favorable by `trigger`, then trail by `trail`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TrailSpec {
    pub basis: StopBasis,
    pub trigger: f64,
    pub trail: f64,
}

/// Stop-loss with buffer (EOD gae.py:2353-2392): the SL level is set as usual,
/// but on a gap the fill is `day_open*(1±buffer_pct/100)` clamped to the bar's
/// high/low, and on an intraday cross the fill is the SL level itself.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SlBuffer {
    pub basis: StopBasis,
    pub value: f64,
    /// Buffer percent applied to the gap-open price.
    pub buffer_pct: f64,
}

/// Breakeven stop: once the leg is favorable by `trigger` (basis), move the SL
/// to the entry price (lock breakeven).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BreakevenSpec {
    pub basis: StopBasis,
    pub trigger: f64,
}

/// Wait & Trade (EOD/AlgoTest): instead of entering at the scheduled entry
/// minute, resolve the strike at that minute, then wait until that strike's
/// premium moves by `value` from the scheduled-minute reference before filling.
/// `rise=true` waits for an upward move, `rise=false` for a downward move.
/// `basis` = `Pct` (percent of the reference premium) or `Points` (absolute
/// premium points). If the move never occurs before the leg's exit, the leg is
/// not taken.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WaitTrade {
    pub basis: StopBasis,
    pub value: f64,
    pub rise: bool,
}

/// Per-leg exit rules. All optional; when none are set the leg exits only at the
/// scheduled time.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct StopSpec {
    pub sl: Option<StopLevel>,
    pub target: Option<StopLevel>,
    pub trail: Option<TrailSpec>,
    #[serde(default)]
    pub sl_buffer: Option<SlBuffer>,
    #[serde(default)]
    pub breakeven: Option<BreakevenSpec>,
}

/// Re-entry mode (EOD): ASAP re-enters at the next bar; REV re-enters on the
/// reversed side; MOMENTUM waits until price re-crosses the trigger level; LAZY
/// re-enters fresh on the next bar (lazy-leg nesting approximated as same leg).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReMode {
    Asap,
    AsapRev,
    Momentum,
    MomentumRev,
    Lazy,
}
impl Default for ReMode {
    fn default() -> Self {
        ReMode::Asap
    }
}
impl ReMode {
    pub fn is_reverse(self) -> bool {
        matches!(self, ReMode::AsapRev | ReMode::MomentumRev)
    }
    pub fn is_momentum(self) -> bool {
        matches!(self, ReMode::Momentum | ReMode::MomentumRev)
    }
}

/// Re-entry after a stop/target exit. Legacy `max`/`fresh` re-enter ASAP-fresh
/// on either exit; the explicit `sl_*` / `target_*` fields (EOD) give separate
/// budgets and modes for SL vs target exits.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ReEntry {
    #[serde(default)]
    pub max: u32,
    #[serde(default)]
    pub fresh: bool,
    #[serde(default)]
    pub sl_count: Option<u32>,
    #[serde(default)]
    pub sl_mode: Option<ReMode>,
    #[serde(default)]
    pub target_count: Option<u32>,
    #[serde(default)]
    pub target_mode: Option<ReMode>,
    /// LAZY re-entry leg overrides (a distinct leg entered on the lazy trigger).
    #[serde(default)]
    pub lazy_opt: Option<OptType>,
    #[serde(default)]
    pub lazy_side: Option<PosSide>,
    #[serde(default)]
    pub lazy_strike: Option<StrikeMode>,
}

impl ReEntry {
    /// Re-entry budget + mode for a stop-loss exit.
    pub fn on_sl(&self) -> Option<(u32, ReMode)> {
        let c = self.sl_count.unwrap_or(self.max);
        if c == 0 {
            return None;
        }
        Some((c, self.sl_mode.unwrap_or(ReMode::Asap)))
    }
    /// Re-entry budget + mode for a target exit.
    pub fn on_target(&self) -> Option<(u32, ReMode)> {
        let c = self.target_count.unwrap_or(self.max);
        if c == 0 {
            return None;
        }
        Some((c, self.target_mode.unwrap_or(ReMode::Asap)))
    }
}

/// Leg instrument segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Segment {
    Options,
    /// Index futures (priced from the `{symbol}_FUT` continuous series).
    Futures,
    /// NIFTY Midcap 100 index position (priced from the `NIFTYMIDCAP100` series).
    Midcap100,
}
impl Default for Segment {
    fn default() -> Self {
        Segment::Options
    }
}

/// One leg. Options use strike/opt_type; Futures/Midcap100 are underlying legs
/// (no strike) priced from a per-minute series, with optional monthly rollover
/// cost when `ul_hypothetical` is set.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Leg {
    #[serde(default)]
    pub segment: Segment,
    pub opt_type: OptType,
    pub side: PosSide,
    pub lots: u32,
    pub expiry: ExpiryType,
    pub strike: StrikeMode,
    pub entry: TimingSpec,
    pub exit: TimingSpec,
    #[serde(default)]
    pub stop: StopSpec,
    #[serde(default)]
    pub re_entry: Option<ReEntry>,
    /// Underlying legs only: hypothetical (synthetic-future) with rollover cost.
    #[serde(default)]
    pub ul_hypothetical: bool,
    #[serde(default)]
    pub ul_cost: f64,
    /// Override the strike step (points) for ATM/ITM/OTM ladders. 0 = derive
    /// from the grid (EOD uses a fixed per-symbol interval).
    #[serde(default)]
    pub strike_gap: f64,
    /// Optional strike buffer (EOD gae.py:956-1009): shift the resolved strike
    /// by `pct%`, CE rounded UP (ceil), PE rounded DOWN (floor) to the grid.
    #[serde(default)]
    pub strike_buffer: Option<StrikeBuffer>,
    /// Optional Wait & Trade: delay entry until the resolved strike's premium
    /// moves by the configured amount from the scheduled-minute reference.
    #[serde(default)]
    pub wait_trade: Option<WaitTrade>,
}

/// Strike buffer: after the base strike is resolved, shift by `pct` percent and
/// snap (CE ceil up, PE floor down) to the strike grid.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StrikeBuffer {
    pub pct: f64,
}

/// Basis for an overall (portfolio) stop level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OverallBasis {
    /// Absolute combined MTM in points (Σ leg points; no rupees).
    Amount,
    /// Percent of total entry premium deployed (Σ entry_px).
    PremiumPct,
    /// Combined MTM in points (alias of Amount; EOD "points" basis × total qty).
    Points,
    /// Underlying (spot) move in absolute points from entry.
    UnderlyingPts,
    /// Underlying (spot) move in percent from entry.
    UnderlyingPct,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OverallLevel {
    pub basis: OverallBasis,
    pub value: f64,
}

/// Portfolio-level exit: closes the whole trade when combined MTM breaches.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct OverallStop {
    pub sl: Option<OverallLevel>,
    pub target: Option<OverallLevel>,
}

/// Entry filter / fixed-entry gate: restrict which entry days are allowed.
/// All fields optional; empty = no restriction on that dimension.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EntryFilter {
    /// Allowed weekdays, 1=Mon..7=Sun. Empty = all.
    #[serde(default)]
    pub weekdays: Vec<u8>,
    /// Explicit allow-list of entry dates (fixed entry). Empty = all.
    #[serde(default)]
    pub allow_dates: Vec<chrono::NaiveDate>,
    /// Dates to block from entry.
    #[serde(default)]
    pub block_dates: Vec<chrono::NaiveDate>,
    /// Fixed-entry date RANGES (EOD segment model): each [start, end] enters on
    /// the segment's first trading day and, if rollover is on, chains same-day
    /// re-entries until the segment end.
    #[serde(default)]
    pub segments: Vec<(chrono::NaiveDate, chrono::NaiveDate)>,
}

impl EntryFilter {
    /// Whether the trade may enter on `day`.
    pub fn allows(&self, day: chrono::NaiveDate) -> bool {
        use chrono::Datelike;
        if !self.weekdays.is_empty() {
            let wd = day.weekday().number_from_monday() as u8;
            if !self.weekdays.contains(&wd) {
                return false;
            }
        }
        if !self.allow_dates.is_empty() && !self.allow_dates.contains(&day) {
            return false;
        }
        if self.block_dates.contains(&day) {
            return false;
        }
        true
    }
}

/// Spot adjustment: exit the whole trade when the underlying spot moves by the
/// given amount from entry (rise / fall / both).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpotAdjust {
    /// "rise" | "fall" | "both"
    pub dir: SpotDir,
    pub basis: StopBasis,
    pub value: f64,
    /// If set, on a breach the whole trade exits and re-enters fresh the same
    /// day, keeping the original scheduled exit (cascades within the cycle).
    #[serde(default)]
    pub reentry: bool,
    /// Max spot-adjust re-entries within one expiry cycle (resets each rollover).
    /// `None` = unlimited.
    #[serde(default)]
    pub max_reentries: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpotDir {
    Rise,
    Fall,
    Both,
}

/// Strike behaviour across rollovers (EOD gae.py:4866-4883). Fresh re-resolves
/// the strike on each rolled trade; Fixed reuses the first trade's strike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RollStrike {
    Fresh,
    Fixed,
}
impl Default for RollStrike {
    fn default() -> Self {
        RollStrike::Fresh
    }
}

/// Square-off mode when a per-leg SL/target fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SquareOff {
    /// Each leg exits independently; others continue (EOD default).
    Partial,
    /// First trigger exits ALL legs the same day (non-trigger legs COMPLETE_*).
    Complete,
}
impl Default for SquareOff {
    fn default() -> Self {
        SquareOff::Partial
    }
}

/// Trade type (AlgoTest): Intraday enters and exits the same trading day; BTST
/// enters today and exits the next trading day; Positional holds across days,
/// scheduled by DTE (the historical default). Positional is the default so
/// existing payloads keep their exact behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TradeType {
    Intraday,
    Btst,
    Positional,
}
impl Default for TradeType {
    fn default() -> Self {
        TradeType::Positional
    }
}

/// A full strategy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Strategy {
    pub symbol: String,
    pub lot_size: i64,
    /// Per-side slippage percent (0..100).
    pub slippage_pct: f64,
    pub legs: Vec<Leg>,
    /// Square-off mode for per-leg SL/target (partial = independent legs).
    #[serde(default)]
    pub square_off: SquareOff,
    /// Strike behaviour across rollovers (fresh re-resolve vs fixed reuse).
    #[serde(default)]
    pub rollover_strike_mode: RollStrike,
    /// Optional portfolio SL/target (combined MTM across all legs).
    #[serde(default)]
    pub overall: Option<OverallStop>,
    /// Optional entry filter / fixed-entry gate.
    #[serde(default)]
    pub filter: Option<EntryFilter>,
    /// Optional spot adjustment (exit whole trade on underlying move).
    #[serde(default)]
    pub spot_adjust: Option<SpotAdjust>,
    /// Rollover: if a leg's traded expiry is within this many days of entry,
    /// roll to the next expiry of the same type. `None` = no rollover.
    #[serde(default)]
    pub rollover_min_days: Option<u32>,
    /// Re-entry rollover (algotest-style): hold the NEXT expiry's contract and
    /// roll continuously across consecutive expiries. Entry = `entry DTE` before
    /// expiry E_k, exit = `exit DTE` before the next expiry E_k+1 (contract held
    /// = E_k+1). Repeats for every consecutive expiry pair across the range.
    #[serde(default)]
    pub rollover_reentry: bool,
    /// Trade type: Intraday / BTST / Positional (default). Intraday and BTST use
    /// a daily cadence (one trade per eligible trading day) and ignore DTE-based
    /// rollover; Positional keeps the DTE-scheduled behaviour.
    #[serde(default)]
    pub trade_type: TradeType,
    /// BTST "delayed restart" exit minute-of-day: exit the overnight leg at this
    /// minute on the next trading day (AlgoTest's 09:16 default) instead of the
    /// leg's configured exit minute. `None` = use the leg's exit minute.
    #[serde(default)]
    pub btst_restart_min: Option<u16>,
    /// Risk-free rate (annualised, e.g. 0.065) for Black-Scholes delta strike
    /// selection. `None` = default 0.065.
    #[serde(default)]
    pub risk_free_rate: Option<f64>,
    /// Dividend yield (annualised) for Black-Scholes delta. `None` = default 0.0.
    #[serde(default)]
    pub dividend_yield: Option<f64>,
    /// Synchronized weekly roll for mixed weekly+monthly strategies: every leg
    /// enters/exits on the WEEKLY boundary (one trade per week), but each leg
    /// holds its OWN tenor's contract — weekly legs the current weekly, monthly
    /// legs a monthly contract resolved relative to the weekly exit. Off (default)
    /// keeps the standard per-leg DTE schedule byte-identical.
    #[serde(default)]
    pub sync_weekly_roll: bool,
    /// In a synchronized weekly roll, what a MONTHLY leg does during the monthly's
    /// own expiry week: `true` (default) = Shift — pre-roll to the next month's
    /// contract (nearest monthly strictly AFTER the weekly exit); `false` =
    /// Continue — keep the current month's contract (nearest monthly ON OR AFTER
    /// the weekly exit), letting it expire with the weekly that week.
    #[serde(default = "default_true")]
    pub monthly_expiry_shift: bool,
}

fn default_true() -> bool {
    true
}
