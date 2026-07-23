//! Memory-bounded, mmap-backed day loader (OOM-safety Layers 1–2).
//!
//! [`DataStore`] opens the per-symbol store, exposes the derived trading-day and
//! expiry calendars, and serves `ITDS2` day-snapshots through a byte-bounded LRU
//! of mmaps. Snapshots are read-only file-backed maps shared via `Arc`, so the
//! optimizer's threads share one mapping per day with no copy.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::NaiveDate;

use crate::calendar::{ExpiryCalendar, TradingCalendar};
use crate::dates::{parse_iso, to_days};
use crate::snapshot::SnapshotReader;

/// Default cap on simultaneously-mapped snapshot bytes before LRU eviction.
pub const DEFAULT_MMAP_CAP_BYTES: usize = 512 * 1024 * 1024;

struct Lru {
    map: HashMap<i32, Arc<SnapshotReader>>,
    order: Vec<i32>, // front = least-recently used
    bytes: usize,
    cap: usize,
}

impl Lru {
    fn touch(&mut self, day: i32) {
        if let Some(pos) = self.order.iter().position(|d| *d == day) {
            self.order.remove(pos);
        }
        self.order.push(day);
    }

    fn insert(&mut self, day: i32, r: Arc<SnapshotReader>) {
        self.bytes += r.len_bytes();
        self.map.insert(day, r);
        self.touch(day);
        self.evict();
    }

    fn evict(&mut self) {
        while self.bytes > self.cap && self.order.len() > 1 {
            let victim = self.order.remove(0);
            if let Some(r) = self.map.remove(&victim) {
                self.bytes -= r.len_bytes();
            }
        }
    }
}

/// Read-only access to one symbol's intraday store.
/// Expiry-date offsets (days) tried when matching an intraday-calendar expiry to
/// the EOD daily table, which may label a holiday-shifted contract by its nominal
/// date. Exact first; ±3 covers holiday shifts without reaching adjacent weeklies.
const DAILY_EXP_OFFSETS: [i32; 7] = [0, 1, -1, 2, -2, 3, -3];

pub struct DataStore {
    symbol: String,
    snap_dir: PathBuf,
    trading: TradingCalendar,
    expiries: ExpiryCalendar,
    lru: Mutex<Lru>,
    /// Daily settlement-close fallback (mmap) for strike-days absent from the
    /// minute snapshots; `None` when `<symbol>/daily_close.idx` is missing.
    daily_close: Option<crate::daily_close::DailyCloseIndex>,
}

impl DataStore {
    /// Open `<data_dir>/<symbol>/`. Derives the trading-day calendar from the
    /// snapshot filenames and the expiry calendar from `expiries.json`.
    pub fn open(data_dir: &Path, symbol: &str) -> anyhow::Result<Self> {
        Self::open_with_cap(data_dir, symbol, DEFAULT_MMAP_CAP_BYTES)
    }

    pub fn open_with_cap(data_dir: &Path, symbol: &str, cap_bytes: usize) -> anyhow::Result<Self> {
        let symbol_dir = data_dir.join(symbol);
        let snap_dir = symbol_dir.join("snapshots");
        anyhow::ensure!(
            snap_dir.is_dir(),
            "no snapshots dir at {}",
            snap_dir.display()
        );

        // Trading days from snapshot filenames `YYYY-MM-DD.its2`.
        let mut days = Vec::new();
        for ent in std::fs::read_dir(&snap_dir)?.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if let Some(stem) = name.strip_suffix(".its2") {
                if let Some(d) = parse_iso(stem) {
                    days.push(d);
                }
            }
        }
        anyhow::ensure!(!days.is_empty(), "no snapshots found in {}", snap_dir.display());
        let trading = TradingCalendar::new(days);

        // Expiry calendar from expiries.json (idx -> ISO date).
        let exp_path = symbol_dir.join("expiries.json");
        let expiries = if exp_path.is_file() {
            let txt = std::fs::read_to_string(&exp_path)?;
            let map: HashMap<String, String> = serde_json::from_str(&txt)?;
            let mut v: Vec<NaiveDate> = map.values().filter_map(|s| parse_iso(s)).collect();
            v.sort_unstable();
            v.dedup();
            ExpiryCalendar::new(v)
        } else {
            ExpiryCalendar::default()
        };

        let daily_close =
            crate::daily_close::DailyCloseIndex::open(&symbol_dir.join("daily_close.idx"));

        Ok(DataStore {
            symbol: symbol.to_string(),
            snap_dir,
            trading,
            expiries,
            lru: Mutex::new(Lru {
                map: HashMap::new(),
                order: Vec::new(),
                bytes: 0,
                cap: cap_bytes,
            }),
            daily_close,
        })
    }

    /// Authoritative daily settlement close (×100) for a strike-day that the
    /// minute snapshots don't cover (deep/illiquid strike that never ticked).
    /// `None` when there's no fallback index or no matching row.
    pub fn daily_close(
        &self,
        date: NaiveDate,
        exp_days: i32,
        strike_x100: i64,
        opt: crate::types::OptType,
    ) -> Option<i64> {
        let idx = self.daily_close.as_ref()?;
        let dd = to_days(date);
        // The intraday calendar labels a holiday-shifted contract by its ACTUAL
        // last trading day (e.g. 28-Jun) while the EOD daily table may store it
        // under the nominal date (29-Jun). Tolerate a few days so the same
        // contract still matches across the two conventions.
        DAILY_EXP_OFFSETS
            .iter()
            .find_map(|&off| idx.get(dd, exp_days + off, strike_x100, opt.as_u8()))
    }

    /// Strike nearest `spot_x100` listed in the daily grid for (date, exp, opt) —
    /// resolves ATM when the intraday grid is empty (newly-shifted contract).
    pub fn daily_nearest_strike(
        &self,
        date: NaiveDate,
        exp_days: i32,
        spot_x100: i64,
        opt: crate::types::OptType,
    ) -> Option<i64> {
        let idx = self.daily_close.as_ref()?;
        let dd = to_days(date);
        DAILY_EXP_OFFSETS
            .iter()
            .find_map(|&off| idx.nearest_strike(dd, exp_days + off, spot_x100, opt.as_u8()))
    }

    pub fn symbol(&self) -> &str {
        &self.symbol
    }

    pub fn trading(&self) -> &TradingCalendar {
        &self.trading
    }

    pub fn expiries(&self) -> &ExpiryCalendar {
        &self.expiries
    }

    /// Snapshot for a trading day, mmapped and cached. `None` if no file exists.
    pub fn day(&self, date: NaiveDate) -> Option<Arc<SnapshotReader>> {
        let key = to_days(date);
        {
            let mut lru = self.lru.lock().unwrap();
            if let Some(r) = lru.map.get(&key).cloned() {
                lru.touch(key);
                return Some(r);
            }
        }
        let path = self
            .snap_dir
            .join(format!("{}.its2", date.format("%Y-%m-%d")));
        let reader = SnapshotReader::open(&path).ok()?;
        let arc = Arc::new(reader);
        let mut lru = self.lru.lock().unwrap();
        // Another thread may have raced us; prefer the existing entry.
        if let Some(r) = lru.map.get(&key).cloned() {
            return Some(r);
        }
        lru.insert(key, arc.clone());
        Some(arc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::from_days;
    use crate::snapshot::{Bar, DaySnapshotBuilder};
    use crate::types::{OptType, BARS_PER_DAY, SESSION_START_MIN};

    fn tmp_root(tag: &str) -> PathBuf {
        let pid = std::process::id();
        let p = std::env::temp_dir().join(format!("idata_store_{tag}_{pid}"));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn open_and_serve() {
        let root = tmp_root("serve");
        let snap_dir = root.join("NIFTY/snapshots");
        std::fs::create_dir_all(&snap_dir).unwrap();

        let date = NaiveDate::from_ymd_opt(2025, 1, 29).unwrap();
        let exp = NaiveDate::from_ymd_opt(2025, 1, 30).unwrap();
        let mut b = DaySnapshotBuilder::new("NIFTY", to_days(date), BARS_PER_DAY, SESSION_START_MIN);
        b.set_spot(12, 2_301_000, 2_302_000, 2_300_000, 2_301_500);
        b.set_contract(to_days(exp), 2_300_000, OptType::Ce, 12, Bar { open: 10000, high: 10100, low: 9900, close: 10050, volume: 500 });
        b.write(&snap_dir.join("2025-01-29.its2")).unwrap();

        std::fs::write(
            root.join("NIFTY/expiries.json"),
            serde_json::to_vec(&serde_json::json!({"0": "2025-01-30"})).unwrap(),
        )
        .unwrap();

        let store = DataStore::open(&root, "NIFTY").unwrap();
        assert_eq!(store.trading().len(), 1);
        assert!(store.trading().contains(date));
        assert_eq!(store.expiries().all(), &[exp]);

        let snap = store.day(date).unwrap();
        let bar = snap.contract_bar(to_days(exp), 2_300_000, OptType::Ce, 12).unwrap();
        assert_eq!(bar.close, 10050);
        // cached second hit
        let snap2 = store.day(date).unwrap();
        assert!(Arc::ptr_eq(&snap, &snap2));
        // missing day
        assert!(store.day(from_days(to_days(date) + 1)).is_none());

        let _ = std::fs::remove_dir_all(&root);
    }
}
