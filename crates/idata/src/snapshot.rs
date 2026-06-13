//! `ITDS2` binary day-snapshot: a memory-mapped, full-chain per-day file holding
//! the real spot OHLC and every option contract's per-minute O/H/L/C/Volume,
//! for O(1) random access with zero deserialization. Read-only file-backed mmap
//! → clean, kernel-evictable pages (OOM-safety Layer 1).
//!
//! Layout (little-endian). All prices/strikes are `value*100`; missing bars use
//! the sentinel [`MISSING`].
//!
//! ```text
//! [Header 64 B]
//!   0  magic "ITD2"            (4)
//!   4  version u8              (1)
//!   5  fields_per_min u8       (1)   = 5  (O,H,L,C,V)
//!   6  minute_count u16        (2)
//!   8  session_start_min u16   (2)
//!   10 _pad u16                (2)
//!   12 trade_date_days i32     (4)   days since 1970-01-01
//!   16 symbol [16]             (16)  null-padded UTF-8
//!   32 expiry_count u32        (4)
//!   36 contract_count u32      (4)
//!   40 _reserved [24]          (24)
//! [Spot]       minute_count * 4  * i32     (O,H,L,C)
//! [ExpiryTab]  expiry_count * 16:
//!                expiry_days i32, strike_count u32, strike_off u32, _pad u32
//! [Strikes]    sum(strike_count) * i64     (per expiry, ascending)
//! [ContractTab] contract_count * 16:
//!                expiry_idx u32, opt_type u8, _pad[3], strike_x100 i64
//!                (sorted by expiry_idx, then strike asc, then CE(0)<PE(1))
//! [Data]       contract_count * minute_count * fields_per_min * i32
//! ```

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

use ahash::AHashMap;
use memmap2::Mmap;

use crate::types::OptType;

pub const MAGIC: &[u8; 4] = b"ITD2";
pub const VERSION: u8 = 2;
pub const FIELDS_PER_MIN: usize = 5; // O,H,L,C,V
const HEADER_LEN: usize = 64;
const EXPIRY_ENTRY_LEN: usize = 16;
const CONTRACT_ENTRY_LEN: usize = 16;

/// Sentinel for "no bar at this minute".
pub const MISSING: i32 = i32::MIN;

/// One option contract's minute bar (prices `*100`, volume raw).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bar {
    pub open: i32,
    pub high: i32,
    pub low: i32,
    pub close: i32,
    pub volume: i32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CKey {
    expiry_days: i32,
    strike_x100: i64,
    opt: u8,
}

/// In-memory accumulator for one trading day, written to an `ITDS2` file.
pub struct DaySnapshotBuilder {
    symbol: String,
    date_days: i32,
    minute_count: u16,
    session_start_min: u16,
    /// `minute_count * 4` interleaved O,H,L,C; sentinel-initialised.
    spot: Vec<i32>,
    contracts: AHashMap<CKey, Vec<i32>>, // each: minute_count * FIELDS_PER_MIN
}

impl DaySnapshotBuilder {
    pub fn new(symbol: &str, date_days: i32, minute_count: u16, session_start_min: u16) -> Self {
        DaySnapshotBuilder {
            symbol: symbol.to_string(),
            date_days,
            minute_count,
            session_start_min,
            spot: vec![MISSING; minute_count as usize * 4],
            contracts: AHashMap::new(),
        }
    }

    #[inline]
    pub fn set_spot(&mut self, bar: u16, o: i32, h: i32, l: i32, c: i32) {
        let i = bar as usize * 4;
        if i + 3 < self.spot.len() {
            self.spot[i] = o;
            self.spot[i + 1] = h;
            self.spot[i + 2] = l;
            self.spot[i + 3] = c;
        }
    }

    #[inline]
    pub fn set_contract(
        &mut self,
        expiry_days: i32,
        strike_x100: i64,
        opt: OptType,
        bar: u16,
        b: Bar,
    ) {
        if bar >= self.minute_count {
            return;
        }
        let key = CKey {
            expiry_days,
            strike_x100,
            opt: opt.as_u8(),
        };
        let mc = self.minute_count as usize;
        let arr = self
            .contracts
            .entry(key)
            .or_insert_with(|| vec![MISSING; mc * FIELDS_PER_MIN]);
        let i = bar as usize * FIELDS_PER_MIN;
        arr[i] = b.open;
        arr[i + 1] = b.high;
        arr[i + 2] = b.low;
        arr[i + 3] = b.close;
        arr[i + 4] = b.volume;
    }

    pub fn contract_count(&self) -> usize {
        self.contracts.len()
    }

    /// Serialize to bytes in the `ITDS2` layout.
    pub fn to_bytes(&self) -> Vec<u8> {
        // Order contracts: by expiry, then strike asc, then CE(0) < PE(1).
        let mut keys: Vec<CKey> = self.contracts.keys().copied().collect();
        keys.sort_by(|a, b| {
            a.expiry_days
                .cmp(&b.expiry_days)
                .then(a.strike_x100.cmp(&b.strike_x100))
                .then(a.opt.cmp(&b.opt))
        });

        // Distinct expiries (sorted) and their strike lists.
        let mut expiries: Vec<i32> = Vec::new();
        for k in &keys {
            if expiries.last() != Some(&k.expiry_days) {
                expiries.push(k.expiry_days);
            }
        }
        let exp_idx: HashMap<i32, u32> = expiries
            .iter()
            .enumerate()
            .map(|(i, e)| (*e, i as u32))
            .collect();

        // Per-expiry sorted-unique strikes.
        let mut strikes_by_exp: Vec<Vec<i64>> = vec![Vec::new(); expiries.len()];
        for k in &keys {
            let ei = exp_idx[&k.expiry_days] as usize;
            let v = &mut strikes_by_exp[ei];
            // keys are sorted, so duplicate strikes (CE+PE) are adjacent.
            if v.last() != Some(&k.strike_x100) {
                v.push(k.strike_x100);
            }
        }

        let mc = self.minute_count as usize;
        let contract_count = keys.len();
        let total_strikes: usize = strikes_by_exp.iter().map(|s| s.len()).sum();

        let spot_bytes = mc * 4 * 4;
        let exp_tab_bytes = expiries.len() * EXPIRY_ENTRY_LEN;
        let strike_bytes = total_strikes * 8;
        let ctab_bytes = contract_count * CONTRACT_ENTRY_LEN;
        let data_bytes = contract_count * mc * FIELDS_PER_MIN * 4;
        let total =
            HEADER_LEN + spot_bytes + exp_tab_bytes + strike_bytes + ctab_bytes + data_bytes;

        let mut out = vec![0u8; total];

        // Header
        out[0..4].copy_from_slice(MAGIC);
        out[4] = VERSION;
        out[5] = FIELDS_PER_MIN as u8;
        out[6..8].copy_from_slice(&self.minute_count.to_le_bytes());
        out[8..10].copy_from_slice(&self.session_start_min.to_le_bytes());
        out[12..16].copy_from_slice(&self.date_days.to_le_bytes());
        let sym = self.symbol.as_bytes();
        let n = sym.len().min(16);
        out[16..16 + n].copy_from_slice(&sym[..n]);
        out[32..36].copy_from_slice(&(expiries.len() as u32).to_le_bytes());
        out[36..40].copy_from_slice(&(contract_count as u32).to_le_bytes());

        let mut off = HEADER_LEN;

        // Spot
        for (i, v) in self.spot.iter().enumerate() {
            let p = off + i * 4;
            out[p..p + 4].copy_from_slice(&v.to_le_bytes());
        }
        off += spot_bytes;

        // Expiry table + remember strike offsets
        let strikes_start = off + exp_tab_bytes;
        let mut soff = strikes_start;
        for (i, e) in expiries.iter().enumerate() {
            let p = off + i * EXPIRY_ENTRY_LEN;
            let sc = strikes_by_exp[i].len() as u32;
            out[p..p + 4].copy_from_slice(&e.to_le_bytes());
            out[p + 4..p + 8].copy_from_slice(&sc.to_le_bytes());
            out[p + 8..p + 12].copy_from_slice(&((soff) as u32).to_le_bytes());
            soff += strikes_by_exp[i].len() * 8;
        }
        off += exp_tab_bytes;

        // Strikes
        for sv in &strikes_by_exp {
            for s in sv {
                out[off..off + 8].copy_from_slice(&s.to_le_bytes());
                off += 8;
            }
        }

        // Contract table
        for k in &keys {
            let ei = exp_idx[&k.expiry_days];
            out[off..off + 4].copy_from_slice(&ei.to_le_bytes());
            out[off + 4] = k.opt;
            out[off + 8..off + 16].copy_from_slice(&k.strike_x100.to_le_bytes());
            off += CONTRACT_ENTRY_LEN;
        }

        // Data
        for k in &keys {
            let arr = &self.contracts[k];
            for v in arr {
                out[off..off + 4].copy_from_slice(&v.to_le_bytes());
                off += 4;
            }
        }

        debug_assert_eq!(off, total);
        out
    }

    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = self.to_bytes();
        let tmp = path.with_extension("its2.tmp");
        {
            let mut f = File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, path)?; // atomic publish
        Ok(())
    }
}

#[inline]
fn rd_i32(b: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
#[inline]
fn rd_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
#[inline]
fn rd_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}
#[inline]
fn rd_i64(b: &[u8], off: usize) -> i64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[off..off + 8]);
    i64::from_le_bytes(a)
}

/// Read-only, mmap-backed view over one `ITDS2` snapshot.
pub struct SnapshotReader {
    mmap: Mmap,
    pub minute_count: u16,
    pub session_start_min: u16,
    pub date_days: i32,
    contract_count: usize,
    spot_off: usize,
    exp_tab_off: usize,
    data_off: usize,
    /// (expiry_days,strike_x100,opt) -> contract index.
    index: AHashMap<(i32, i64, u8), u32>,
    expiries: Vec<i32>,
}

impl SnapshotReader {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let file = File::open(path)?;
        let mmap = unsafe { Mmap::map(&file)? };
        Self::from_mmap(mmap)
    }

    fn from_mmap(mmap: Mmap) -> anyhow::Result<Self> {
        let b = &mmap[..];
        anyhow::ensure!(b.len() >= HEADER_LEN, "snapshot too small");
        anyhow::ensure!(&b[0..4] == MAGIC, "bad magic");
        anyhow::ensure!(b[4] == VERSION, "unsupported version {}", b[4]);
        let fields = b[5] as usize;
        anyhow::ensure!(fields == FIELDS_PER_MIN, "unexpected fields_per_min");
        let minute_count = rd_u16(b, 6);
        let session_start_min = rd_u16(b, 8);
        let date_days = rd_i32(b, 12);
        let expiry_count = rd_u32(b, 32) as usize;
        let contract_count = rd_u32(b, 36) as usize;

        let mc = minute_count as usize;
        let spot_off = HEADER_LEN;
        let exp_tab_off = spot_off + mc * 4 * 4;

        // Sum strike counts to find contract-table offset.
        let mut total_strikes = 0usize;
        let mut expiries = Vec::with_capacity(expiry_count);
        for i in 0..expiry_count {
            let p = exp_tab_off + i * EXPIRY_ENTRY_LEN;
            expiries.push(rd_i32(b, p));
            total_strikes += rd_u32(b, p + 4) as usize;
        }
        let strikes_off = exp_tab_off + expiry_count * EXPIRY_ENTRY_LEN;
        let ctab_off = strikes_off + total_strikes * 8;
        let data_off = ctab_off + contract_count * CONTRACT_ENTRY_LEN;
        anyhow::ensure!(
            data_off + contract_count * mc * FIELDS_PER_MIN * 4 <= b.len(),
            "snapshot truncated"
        );

        // Build contract index.
        let mut index = AHashMap::with_capacity(contract_count);
        for ci in 0..contract_count {
            let p = ctab_off + ci * CONTRACT_ENTRY_LEN;
            let ei = rd_u32(b, p) as usize;
            let opt = b[p + 4];
            let strike = rd_i64(b, p + 8);
            let edays = expiries[ei];
            index.insert((edays, strike, opt), ci as u32);
        }

        Ok(SnapshotReader {
            mmap,
            minute_count,
            session_start_min,
            date_days,
            contract_count,
            spot_off,
            exp_tab_off,
            data_off,
            index,
            expiries,
        })
    }

    pub fn expiries(&self) -> &[i32] {
        &self.expiries
    }

    pub fn contract_count(&self) -> usize {
        self.contract_count
    }

    /// Size of the mapped file in bytes (for the loader's byte-bounded LRU).
    pub fn len_bytes(&self) -> usize {
        self.mmap.len()
    }

    /// Spot OHLC (`*100`) at session bar `bar`, or `None` if missing/out-of-range.
    pub fn spot_bar(&self, bar: u16) -> Option<[i32; 4]> {
        if bar >= self.minute_count {
            return None;
        }
        let b = &self.mmap[..];
        let p = self.spot_off + bar as usize * 4 * 4;
        let o = rd_i32(b, p);
        if o == MISSING {
            return None;
        }
        Some([o, rd_i32(b, p + 4), rd_i32(b, p + 8), rd_i32(b, p + 12)])
    }

    /// Strikes (ascending, `*100`) available for an expiry.
    pub fn strikes_for(&self, expiry_days: i32) -> &[i64] {
        let b = &self.mmap[..];
        let ei = match self.expiries.binary_search(&expiry_days) {
            Ok(i) => i,
            Err(_) => return &[],
        };
        let p = self.exp_tab_off + ei * EXPIRY_ENTRY_LEN;
        let sc = rd_u32(b, p + 4) as usize;
        let so = rd_u32(b, p + 8) as usize;
        // Safety: bounds validated at open(); reinterpret the LE i64 region.
        let bytes = &b[so..so + sc * 8];
        unsafe { std::slice::from_raw_parts(bytes.as_ptr() as *const i64, sc) }
    }

    /// One contract's bar at session `bar`, or `None` if absent.
    pub fn contract_bar(
        &self,
        expiry_days: i32,
        strike_x100: i64,
        opt: OptType,
        bar: u16,
    ) -> Option<Bar> {
        if bar >= self.minute_count {
            return None;
        }
        let ci = *self.index.get(&(expiry_days, strike_x100, opt.as_u8()))? as usize;
        let b = &self.mmap[..];
        let stride = self.minute_count as usize * FIELDS_PER_MIN * 4;
        let p = self.data_off + ci * stride + bar as usize * FIELDS_PER_MIN * 4;
        let close = rd_i32(b, p + 12);
        let open = rd_i32(b, p);
        if open == MISSING && close == MISSING {
            return None;
        }
        Some(Bar {
            open,
            high: rd_i32(b, p + 4),
            low: rd_i32(b, p + 8),
            close,
            volume: rd_i32(b, p + 16),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile_lite::tmp_path;

    // Tiny inline temp-path helper to avoid an extra dependency.
    mod tempfile_lite {
        use std::path::PathBuf;
        static CTR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        pub fn tmp_path(tag: &str) -> PathBuf {
            let n = CTR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let pid = std::process::id();
            std::env::temp_dir().join(format!("itds2_{tag}_{pid}_{n}.its2"))
        }
    }

    #[test]
    fn roundtrip_snapshot() {
        let mut bld = DaySnapshotBuilder::new("NIFTY", 20000, 375, 555);
        bld.set_spot(0, 2_200_000, 2_201_000, 2_199_000, 2_200_500);
        bld.set_spot(12, 2_205_000, 2_206_000, 2_204_000, 2_205_500);
        // Two strikes, CE+PE, on one expiry.
        let exp = 20010;
        bld.set_contract(exp, 2_200_000, OptType::Ce, 12, Bar { open: 12000, high: 12500, low: 11800, close: 12300, volume: 1500 });
        bld.set_contract(exp, 2_200_000, OptType::Pe, 12, Bar { open: 9000, high: 9200, low: 8800, close: 8900, volume: 900 });
        bld.set_contract(exp, 2_205_000, OptType::Ce, 12, Bar { open: 8000, high: 8200, low: 7900, close: 8100, volume: 700 });

        let path = tmp_path("rt");
        bld.write(&path).unwrap();
        let r = SnapshotReader::open(&path).unwrap();

        assert_eq!(r.date_days, 20000);
        assert_eq!(r.minute_count, 375);
        assert_eq!(r.contract_count(), 3);
        assert_eq!(r.expiries(), &[exp]);
        assert_eq!(r.strikes_for(exp), &[2_200_000, 2_205_000]);

        assert_eq!(r.spot_bar(0), Some([2_200_000, 2_201_000, 2_199_000, 2_200_500]));
        assert_eq!(r.spot_bar(1), None); // missing

        let ce = r.contract_bar(exp, 2_200_000, OptType::Ce, 12).unwrap();
        assert_eq!(ce.close, 12300);
        assert_eq!(ce.volume, 1500);
        let pe = r.contract_bar(exp, 2_200_000, OptType::Pe, 12).unwrap();
        assert_eq!(pe.close, 8900);
        assert!(r.contract_bar(exp, 2_200_000, OptType::Ce, 13).is_none()); // missing minute
        assert!(r.contract_bar(exp, 9_999_999, OptType::Ce, 12).is_none()); // unknown strike

        let _ = std::fs::remove_file(&path);
    }
}
