//! Core domain types shared across the data layer and engine.
//!
//! Prices and strikes are stored as fixed-point hundredths (`i64 = value * 100`)
//! to match the EOD store's collision-free handling and avoid float hashing.

use serde::{Deserialize, Serialize};

/// NSE intraday session: 09:15 .. 15:30 IST. Minutes are measured from midnight.
pub const SESSION_START_MIN: u16 = 9 * 60 + 15; // 555
pub const SESSION_END_MIN: u16 = 15 * 60 + 30; // 930
/// Bars per trading day, one per minute over the inclusive 09:15..=15:29 window.
/// (The 15:30 close bar, when present, is treated as the final scheduled bar.)
pub const BARS_PER_DAY: u16 = SESSION_END_MIN - SESSION_START_MIN; // 375

/// Option right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OptType {
    Ce,
    Pe,
}

impl OptType {
    #[inline]
    pub fn as_u8(self) -> u8 {
        match self {
            OptType::Ce => 0,
            OptType::Pe => 1,
        }
    }

    #[inline]
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(OptType::Ce),
            1 => Some(OptType::Pe),
            _ => None,
        }
    }

    /// Parse a `CE`/`PE` token (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "CE" => Some(OptType::Ce),
            "PE" => Some(OptType::Pe),
            _ => None,
        }
    }
}

/// Long/short side of a leg.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PosSide {
    Buy,
    Sell,
}

impl PosSide {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "BUY" | "B" | "LONG" => Some(PosSide::Buy),
            "SELL" | "S" | "SHORT" => Some(PosSide::Sell),
            _ => None,
        }
    }
}

/// Fixed-point price/strike in hundredths of a rupee (`value * 100`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Px(pub i64);

impl Px {
    pub const ZERO: Px = Px(0);

    /// Build from a rupee float, rounding to the nearest hundredth.
    #[inline]
    pub fn from_f64(v: f64) -> Px {
        Px((v * 100.0).round() as i64)
    }

    #[inline]
    pub fn to_f64(self) -> f64 {
        self.0 as f64 / 100.0
    }

    #[inline]
    pub fn is_zero(self) -> bool {
        self.0 == 0
    }
}

/// Convert an `HH:MM` (or `HH:MM:SS`) clock string into a minute-of-day.
pub fn clock_to_min(s: &str) -> Option<u16> {
    let mut it = s.trim().split(':');
    let h: u16 = it.next()?.trim().parse().ok()?;
    let m: u16 = it.next()?.trim().parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some(h * 60 + m)
}

/// Session-relative bar index (0-based from 09:15) for a minute-of-day, if it
/// falls within the trading session.
#[inline]
pub fn session_bar_index(minute_of_day: u16) -> Option<u16> {
    if minute_of_day < SESSION_START_MIN || minute_of_day > SESSION_END_MIN {
        None
    } else {
        Some(minute_of_day - SESSION_START_MIN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn px_roundtrip() {
        assert_eq!(Px::from_f64(123.45).0, 12345);
        assert_eq!(Px::from_f64(0.05).0, 5);
        assert!((Px(12345).to_f64() - 123.45).abs() < 1e-9);
    }

    #[test]
    fn opt_side_parse() {
        assert_eq!(OptType::parse("ce"), Some(OptType::Ce));
        assert_eq!(OptType::parse("PE"), Some(OptType::Pe));
        assert_eq!(OptType::parse("xx"), None);
        assert_eq!(PosSide::parse("Sell"), Some(PosSide::Sell));
    }

    #[test]
    fn clock_and_bars() {
        assert_eq!(clock_to_min("09:15"), Some(555));
        assert_eq!(clock_to_min("15:30:00"), Some(930));
        assert_eq!(clock_to_min("9:27"), Some(567));
        assert_eq!(session_bar_index(555), Some(0));
        assert_eq!(session_bar_index(567), Some(12)); // 09:27 -> bar 12
        assert_eq!(session_bar_index(540), None); // 09:00 pre-open
        assert_eq!(BARS_PER_DAY, 375);
    }
}
