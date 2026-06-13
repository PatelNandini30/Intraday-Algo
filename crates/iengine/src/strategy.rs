//! Strategy specification (mirrors the EOD strategy_types surface).
//!
//! TODO(Phase 2–3): full leg/strike/exit/re-entry/filter model. This stub fixes
//! the entry/exit timing model agreed with the user:
//!   - DTE picks the *days* (EOD `trading_day_before`), time-of-day picks the
//!     *minute* (e.g. entry 09:27, exit 15:15);
//!   - fills at the 1-minute candle CLOSE; SL/target detected via candle H/L.

use serde::{Deserialize, Serialize};

/// Which expiry a leg trades, relative to the entry day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExpiryType {
    Weekly,
    NextWeekly,
    Monthly,
    NextMonthly,
}

/// Entry/exit timing: a days-before-expiry count plus a clock time-of-day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimingSpec {
    /// Days before expiry (EOD semantics: 0 = on/at expiry).
    pub days_before_expiry: u32,
    /// Minute-of-day for the fill (e.g. 567 = 09:27).
    pub minute_of_day: u16,
}
