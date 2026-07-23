//! Expiry & trading-day calendars, derived entirely from the ingested data
//! (no external feed). Implements the EOD `trading_day_before` DTE math and the
//! weekly/monthly expiry classification, so intraday scheduling matches EOD.

use chrono::{Datelike, Duration, NaiveDate};

/// Sorted, de-duplicated list of trading sessions present in the data.
#[derive(Debug, Clone, Default)]
pub struct TradingCalendar {
    days: Vec<NaiveDate>,
}

impl TradingCalendar {
    pub fn new(mut days: Vec<NaiveDate>) -> Self {
        days.sort_unstable();
        days.dedup();
        TradingCalendar { days }
    }

    pub fn days(&self) -> &[NaiveDate] {
        &self.days
    }

    pub fn len(&self) -> usize {
        self.days.len()
    }

    pub fn is_empty(&self) -> bool {
        self.days.is_empty()
    }

    pub fn contains(&self, d: NaiveDate) -> bool {
        self.days.binary_search(&d).is_ok()
    }

    /// EOD-identical day selection relative to an expiry.
    ///
    /// * `days_before == 0` → the most recent trading day **on or before** the
    ///   expiry (handles holiday-shifted expiries: only real dates are used).
    /// * `days_before == k (k>=1)` → the `k`-th trading day **strictly before**
    ///   the expiry (1-based: `k=1` is the trading day immediately before it).
    ///
    /// Returns `None` if there aren't enough trading days.
    pub fn trading_day_before(&self, expiry: NaiveDate, days_before: u32) -> Option<NaiveDate> {
        if self.days.is_empty() {
            return None;
        }
        if days_before == 0 {
            // count of days <= expiry; last such is at idx-1
            let idx = self.days.partition_point(|d| *d <= expiry);
            if idx == 0 {
                None
            } else {
                Some(self.days[idx - 1])
            }
        } else {
            // count of days strictly < expiry; step back `days_before` from there
            let p = self.days.partition_point(|d| *d < expiry);
            let k = days_before as usize;
            if p >= k {
                Some(self.days[p - k])
            } else {
                None
            }
        }
    }
}

/// Whether an expiry is the monthly (last weekly of its calendar month) or a
/// regular weekly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpiryKind {
    Weekly,
    Monthly,
}

/// Sorted, de-duplicated expiries with weekly/monthly classification.
///
/// Classification rule (matches EOD): the **last expiry of each *settlement*
/// month** is that month's *monthly*; all others are *weeklies*. Settlement
/// month is the expiry's calendar month AFTER shifting it forward to its
/// canonical expiry weekday (see `settlement_ym`) — so a weekly that was pulled
/// back into the prior month by a start-of-month holiday (e.g. 30-Apr-2025,
/// pulled from the 01-May Maharashtra-Day holiday) is correctly attributed to
/// its true month and does NOT usurp the real monthly (24-Apr-2025).
#[derive(Debug, Clone, Default)]
pub struct ExpiryCalendar {
    expiries: Vec<NaiveDate>,
    /// Parallel to `expiries`: the classification of each.
    kinds: Vec<ExpiryKind>,
}

impl ExpiryCalendar {
    pub fn new(mut expiries: Vec<NaiveDate>) -> Self {
        expiries.sort_unstable();
        expiries.dedup();
        let kinds = Self::classify(&expiries);
        ExpiryCalendar { expiries, kinds }
    }

    /// Settlement (year, month) of an expiry: the expiry shifted forward to its
    /// canonical expiry weekday — the LATEST weekday among that calendar month's
    /// expiries. Holiday shifts only ever move an expiry EARLIER (to the prior
    /// trading day), so the month's max weekday is the un-shifted expiry day
    /// (Thursday pre-Sep-2025, Tuesday after — inferred, not hard-coded). A
    /// weekly pulled back from the next month (its natural day is a start-of-
    /// month holiday) then settles in its TRUE month.
    fn settlement_ym(expiries: &[NaiveDate], e: NaiveDate) -> (i32, u32) {
        let canon = expiries
            .iter()
            .filter(|x| x.year() == e.year() && x.month() == e.month())
            .map(|x| x.weekday().num_days_from_monday())
            .max()
            .unwrap_or_else(|| e.weekday().num_days_from_monday());
        let ahead = (canon + 7 - e.weekday().num_days_from_monday()) % 7;
        let s = e + Duration::days(ahead as i64);
        (s.year(), s.month())
    }

    fn classify(expiries: &[NaiveDate]) -> Vec<ExpiryKind> {
        let n = expiries.len();
        let mut kinds = vec![ExpiryKind::Weekly; n];
        if n == 0 {
            return kinds;
        }
        // The monthly is the last expiry of each SETTLEMENT month (not calendar
        // month), so a pulled-back next-month weekly doesn't usurp the monthly.
        let settle: Vec<(i32, u32)> =
            expiries.iter().map(|e| Self::settlement_ym(expiries, *e)).collect();
        for i in 0..n {
            let is_last = match settle.get(i + 1) {
                None => true,
                Some(next) => *next != settle[i],
            };
            if is_last {
                kinds[i] = ExpiryKind::Monthly;
            }
        }
        kinds
    }

    pub fn all(&self) -> &[NaiveDate] {
        &self.expiries
    }

    pub fn kind(&self, expiry: NaiveDate) -> Option<ExpiryKind> {
        self.expiries
            .binary_search(&expiry)
            .ok()
            .map(|i| self.kinds[i])
    }

    /// First weekly expiry on/after `from` (the "current" weekly when standing
    /// on `from`). `from` is typically the entry/anchor trading day.
    pub fn current_weekly(&self, from: NaiveDate) -> Option<NaiveDate> {
        self.expiries.iter().copied().find(|e| *e >= from)
    }

    /// The N-th weekly on/after `from` (n=0 → current weekly, n=1 → next, ...).
    pub fn nth_weekly(&self, from: NaiveDate, n: usize) -> Option<NaiveDate> {
        self.expiries
            .iter()
            .copied()
            .filter(|e| *e >= from)
            .nth(n)
    }

    /// First monthly expiry on/after `from`.
    pub fn current_monthly(&self, from: NaiveDate) -> Option<NaiveDate> {
        self.expiries
            .iter()
            .zip(self.kinds.iter())
            .find(|(e, k)| **e >= from && **k == ExpiryKind::Monthly)
            .map(|(e, _)| *e)
    }

    /// The N-th monthly on/after `from` (n=0 → current monthly, n=1 → next, ...).
    pub fn nth_monthly(&self, from: NaiveDate, n: usize) -> Option<NaiveDate> {
        self.expiries
            .iter()
            .zip(self.kinds.iter())
            .filter(|(e, k)| **e >= from && **k == ExpiryKind::Monthly)
            .map(|(e, _)| *e)
            .nth(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn sample_days() -> TradingCalendar {
        // Mon-Fri of two weeks, skipping a holiday on Wed 10 Jan to test
        // holiday-shift handling.
        TradingCalendar::new(vec![
            d(2024, 1, 1),
            d(2024, 1, 2),
            d(2024, 1, 3),
            d(2024, 1, 4),
            d(2024, 1, 5),
            d(2024, 1, 8),
            d(2024, 1, 9),
            // 10 Jan holiday (absent)
            d(2024, 1, 11),
            d(2024, 1, 12),
        ])
    }

    #[test]
    fn dte_zero_is_on_or_before_expiry() {
        let cal = sample_days();
        // Expiry Thu 11 Jan, 0 days before → 11 Jan itself.
        assert_eq!(cal.trading_day_before(d(2024, 1, 11), 0), Some(d(2024, 1, 11)));
        // Expiry on a holiday (10 Jan) → most recent trading day on/before = 9 Jan.
        assert_eq!(cal.trading_day_before(d(2024, 1, 10), 0), Some(d(2024, 1, 9)));
    }

    #[test]
    fn dte_k_is_strictly_before() {
        let cal = sample_days();
        // 1 day before 11 Jan → 9 Jan (10 Jan is a holiday, skipped).
        assert_eq!(cal.trading_day_before(d(2024, 1, 11), 1), Some(d(2024, 1, 9)));
        // 2 days before 11 Jan → 8 Jan.
        assert_eq!(cal.trading_day_before(d(2024, 1, 11), 2), Some(d(2024, 1, 8)));
        // 3 days before 11 Jan → 5 Jan.
        assert_eq!(cal.trading_day_before(d(2024, 1, 11), 3), Some(d(2024, 1, 5)));
    }

    #[test]
    fn dte_underflow_returns_none() {
        let cal = sample_days();
        assert_eq!(cal.trading_day_before(d(2024, 1, 1), 1), None);
        assert_eq!(cal.trading_day_before(d(2023, 12, 31), 0), None);
    }

    #[test]
    fn weekly_monthly_classification() {
        // Jan weeklies 4/11/18/25 + Feb 1; Jan monthly = 25 (last in Jan).
        let exp = ExpiryCalendar::new(vec![
            d(2024, 1, 4),
            d(2024, 1, 11),
            d(2024, 1, 18),
            d(2024, 1, 25),
            d(2024, 2, 1),
            d(2024, 2, 29),
        ]);
        assert_eq!(exp.kind(d(2024, 1, 4)), Some(ExpiryKind::Weekly));
        assert_eq!(exp.kind(d(2024, 1, 25)), Some(ExpiryKind::Monthly));
        assert_eq!(exp.kind(d(2024, 2, 29)), Some(ExpiryKind::Monthly));
        assert_eq!(exp.kind(d(2024, 2, 1)), Some(ExpiryKind::Weekly));

        // Selection relative to standing on 5 Jan.
        let from = d(2024, 1, 5);
        assert_eq!(exp.current_weekly(from), Some(d(2024, 1, 11)));
        assert_eq!(exp.nth_weekly(from, 1), Some(d(2024, 1, 18)));
        assert_eq!(exp.current_monthly(from), Some(d(2024, 1, 25)));
        assert_eq!(exp.nth_monthly(from, 1), Some(d(2024, 2, 29)));
    }
}
