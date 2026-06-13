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
    /// Absolute premium points (rupees).
    Points,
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

/// Per-leg exit rules. All optional; when none are set the leg exits only at the
/// scheduled time.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct StopSpec {
    pub sl: Option<StopLevel>,
    pub target: Option<StopLevel>,
    pub trail: Option<TrailSpec>,
}

/// Re-entry after a stop/target exit: re-enter the same leg up to `max` times,
/// before the scheduled exit. `fresh` re-resolves the strike at re-entry;
/// otherwise the original strike is reused.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ReEntry {
    pub max: u32,
    #[serde(default)]
    pub fresh: bool,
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
}

/// Basis for an overall (portfolio) stop level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OverallBasis {
    /// Absolute rupees of combined MTM.
    Amount,
    /// Percent of total entry premium deployed (Σ entry_px × qty).
    PremiumPct,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpotDir {
    Rise,
    Fall,
    Both,
}

/// A full strategy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Strategy {
    pub symbol: String,
    pub lot_size: i64,
    /// Per-side slippage percent (0..100).
    pub slippage_pct: f64,
    pub legs: Vec<Leg>,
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
}
