//! Date helpers: `NaiveDate` ↔ days-since-epoch, ISO / source parsing, and the
//! `DDMMMYY` expiry-token parser used in contract filenames.

use chrono::{Datelike, Duration, NaiveDate};

/// The snapshot epoch (days are measured from here, matching i32 storage).
fn epoch() -> NaiveDate {
    NaiveDate::from_ymd_opt(1970, 1, 1).unwrap()
}

/// Days since 1970-01-01 (UTC calendar days).
pub fn to_days(d: NaiveDate) -> i32 {
    (d - epoch()).num_days() as i32
}

/// Inverse of [`to_days`].
pub fn from_days(days: i32) -> NaiveDate {
    epoch() + Duration::days(days as i64)
}

/// Parse an ISO `YYYY-MM-DD` date.
pub fn parse_iso(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok()
}

/// Parse a `DDMMMYY` expiry token (e.g. `01AUG24`, `06FEB25`) into a date.
pub fn parse_expiry_token(tok: &str) -> Option<NaiveDate> {
    let t = tok.trim();
    if t.len() != 7 {
        return None;
    }
    let dd: u32 = t[0..2].parse().ok()?;
    let mon = month_from_abbr(&t[2..5])?;
    let yy: i32 = t[5..7].parse().ok()?;
    let year = 2000 + yy; // contracts are 21st-century
    NaiveDate::from_ymd_opt(year, mon, dd)
}

fn month_from_abbr(m: &str) -> Option<u32> {
    Some(match m.to_ascii_uppercase().as_str() {
        "JAN" => 1,
        "FEB" => 2,
        "MAR" => 3,
        "APR" => 4,
        "MAY" => 5,
        "JUN" => 6,
        "JUL" => 7,
        "AUG" => 8,
        "SEP" => 9,
        "OCT" => 10,
        "NOV" => 11,
        "DEC" => 12,
        _ => return None,
    })
}

/// `(year, month)` key for shard bucketing.
pub fn year_month(d: NaiveDate) -> (i32, u32) {
    (d.year(), d.month())
}

/// Inclusive list of `(year, month)` buckets spanning `[from, to]`.
pub fn months_between(from: NaiveDate, to: NaiveDate) -> Vec<(i32, u32)> {
    let mut out = Vec::new();
    let (mut y, mut m) = (from.year(), from.month());
    let (ey, em) = (to.year(), to.month());
    while (y, m) <= (ey, em) {
        out.push((y, m));
        if m == 12 {
            y += 1;
            m = 1;
        } else {
            m += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_roundtrip() {
        let d = NaiveDate::from_ymd_opt(2025, 2, 6).unwrap();
        assert_eq!(from_days(to_days(d)), d);
        // 1970-01-02 is day 1.
        assert_eq!(to_days(NaiveDate::from_ymd_opt(1970, 1, 2).unwrap()), 1);
    }

    #[test]
    fn expiry_token() {
        assert_eq!(parse_expiry_token("06FEB25"), NaiveDate::from_ymd_opt(2025, 2, 6));
        assert_eq!(parse_expiry_token("01AUG24"), NaiveDate::from_ymd_opt(2024, 8, 1));
        assert_eq!(parse_expiry_token("31DEC26"), NaiveDate::from_ymd_opt(2026, 12, 31));
        assert_eq!(parse_expiry_token("bad"), None);
    }

    #[test]
    fn iso_and_months() {
        assert_eq!(parse_iso("2025-01-01"), NaiveDate::from_ymd_opt(2025, 1, 1));
        let ms = months_between(
            NaiveDate::from_ymd_opt(2025, 11, 15).unwrap(),
            NaiveDate::from_ymd_opt(2026, 2, 3).unwrap(),
        );
        assert_eq!(ms, vec![(2025, 11), (2025, 12), (2026, 1), (2026, 2)]);
    }
}
