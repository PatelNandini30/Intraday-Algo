//! Daily settlement-close fallback index (mmap, binary-searched).
//!
//! Fills the gaps where the intraday **minute** feed lacks a strike-day that only
//! NSE's **daily** bhavcopy carries — e.g. a deep-ITM strike during a crash that
//! never ticked all day, so it has zero minute bars but does have an official
//! daily close. A scheduled fill then uses that authoritative close instead of
//! dropping the whole trade (which is why the EOD product, priced off daily
//! closes, never skips where the intraday engine did).
//!
//! File `<symbol>/daily_close.idx`: fixed 24-byte little-endian rows, sorted by
//! (date_days, exp_days, strike_x100, opt): `i32 date_days, i32 exp_days,
//! i64 strike_x100, u8 opt (0=CE,1=PE) + 3 pad, i32 close_x100`. mmap keeps it
//! out of heap — only the touched pages fault in, so lookups stay OOM-safe.

use memmap2::Mmap;
use std::fs::File;
use std::path::Path;

const ROW: usize = 24;

pub struct DailyCloseIndex {
    mmap: Mmap,
    rows: usize,
}

impl DailyCloseIndex {
    /// Open the index, or `None` if the file is absent/unreadable.
    pub fn open(path: &Path) -> Option<Self> {
        let f = File::open(path).ok()?;
        let mmap = unsafe { Mmap::map(&f).ok()? };
        let rows = mmap.len() / ROW;
        Some(DailyCloseIndex { mmap, rows })
    }

    fn key_at(&self, i: usize) -> (i32, i32, i64, u8) {
        let b = &self.mmap[i * ROW..i * ROW + ROW];
        (
            i32::from_le_bytes(b[0..4].try_into().unwrap()),
            i32::from_le_bytes(b[4..8].try_into().unwrap()),
            i64::from_le_bytes(b[8..16].try_into().unwrap()),
            b[16],
        )
    }

    /// Listed strike (×100) nearest `spot_x100` for (date, expiry, opt) in the
    /// daily grid — used to resolve ATM when the intraday grid for a
    /// newly-listed/illiquid contract is empty on the entry day.
    pub fn nearest_strike(&self, date_days: i32, exp_days: i32, spot_x100: i64, opt: u8) -> Option<i64> {
        // Lower bound of the (date, exp) block.
        let key = (date_days, exp_days, i64::MIN, 0u8);
        let (mut lo, mut hi) = (0usize, self.rows);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.key_at(mid) < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let mut best: Option<(i64, i64)> = None; // (distance, strike)
        let mut i = lo;
        while i < self.rows {
            let (dd, ed, sx, ox) = self.key_at(i);
            if dd != date_days || ed != exp_days {
                break;
            }
            if ox == opt {
                let dist = (sx - spot_x100).abs();
                if best.map_or(true, |(bd, _)| dist < bd) {
                    best = Some((dist, sx));
                }
            }
            i += 1;
        }
        best.map(|(_, s)| s)
    }

    /// Daily close (×100) for the exact (date, expiry, strike, opt), or `None`.
    pub fn get(&self, date_days: i32, exp_days: i32, strike_x100: i64, opt: u8) -> Option<i64> {
        let key = (date_days, exp_days, strike_x100, opt);
        let (mut lo, mut hi) = (0usize, self.rows);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.key_at(mid) < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < self.rows && self.key_at(lo) == key {
            let b = &self.mmap[lo * ROW + 20..lo * ROW + 24];
            Some(i32::from_le_bytes(b.try_into().unwrap()) as i64)
        } else {
            None
        }
    }
}
