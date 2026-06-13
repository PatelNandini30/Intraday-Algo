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

/// One option leg.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Leg {
    pub opt_type: OptType,
    pub side: PosSide,
    pub lots: u32,
    pub expiry: ExpiryType,
    pub strike: StrikeMode,
    pub entry: TimingSpec,
    pub exit: TimingSpec,
}

/// A full strategy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Strategy {
    pub symbol: String,
    pub lot_size: i64,
    /// Per-side slippage percent (0..100).
    pub slippage_pct: f64,
    pub legs: Vec<Leg>,
}
