//! SMB-CSV → local store migration.
//!
//! Source (verified read-only this session): Zerodha share, per-contract CSVs
//! `NIFTY{DDMMMYY}{STRIKE}{CE|PE}.csv` with header
//! `Ticker,Date,Time,Expiry Date,Open,High,Low,Close,Volume,Open Interest,Padding Flag`.
//! Rules: filter `Padding Flag == 1`; UNION primary + fallback dirs (fallback
//! supplies `06FEB25` missing from primary); skip `GlobalDataFeed *` subdirs.
//!
//! Memory-bounded external merge (OOM-safety Layer 2):
//!   Phase A: stream every contract file once → append fixed-size records to
//!            per-month disk shards (constant RAM).
//!   Phase B: per month, group the shard by trading day → build one `ITDS2`
//!            full-chain snapshot per day → write atomically → free the month.
//! Then write `expiries.json` and update the SQLite manifest (idempotent).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use chrono::{NaiveDate, Utc};
use rayon::prelude::*;
use sha2::{Digest, Sha256};

use crate::csvio::{for_each_bar_file, RawBar};
use crate::dates::{from_days, months_between, parse_expiry_token, to_days, year_month};
use crate::manifest::Manifest;
use crate::snapshot::{Bar, DaySnapshotBuilder};
use crate::types::{OptType, SESSION_START_MIN};

/// Parsed components of a per-contract option filename.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractName {
    pub symbol: String,
    /// Expiry token `DDMMMYY` exactly as written in the filename.
    pub expiry_token: String,
    pub strike_x100: i64,
    pub opt_type: OptType,
}

/// Parse `NIFTY01AUG2421750CE.csv` → its components. Returns `None` for any name
/// that doesn't match the per-contract option pattern (e.g. subdirectories).
pub fn parse_contract_filename(name: &str) -> Option<ContractName> {
    let stem = name.strip_suffix(".csv")?;
    let (head, opt) = if let Some(h) = stem.strip_suffix("CE") {
        (h, OptType::Ce)
    } else if let Some(h) = stem.strip_suffix("PE") {
        (h, OptType::Pe)
    } else {
        return None;
    };
    let bytes = head.as_bytes();
    for i in 0..bytes.len().saturating_sub(6) {
        let is_dd = bytes[i].is_ascii_digit() && bytes[i + 1].is_ascii_digit();
        let is_mmm = bytes[i + 2].is_ascii_alphabetic()
            && bytes[i + 3].is_ascii_alphabetic()
            && bytes[i + 4].is_ascii_alphabetic();
        let is_yy = bytes[i + 5].is_ascii_digit() && bytes[i + 6].is_ascii_digit();
        if is_dd && is_mmm && is_yy {
            let symbol = &head[..i];
            let expiry_token = &head[i..i + 7];
            let strike_str = &head[i + 7..];
            if symbol.is_empty() || strike_str.is_empty() {
                continue;
            }
            let strike: f64 = strike_str.parse().ok()?;
            return Some(ContractName {
                symbol: symbol.to_string(),
                expiry_token: expiry_token.to_string(),
                strike_x100: (strike * 100.0).round() as i64,
                opt_type: opt,
            });
        }
    }
    None
}

/// Migration parameters.
#[derive(Debug, Clone)]
pub struct MigrateConfig {
    pub symbol: String,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub data_dir: PathBuf,
    /// Option dirs in priority order (primary first, then fallback).
    pub options_dirs: Vec<PathBuf>,
    pub spot_file: PathBuf,
    pub minute_count: u16,
    pub force: bool,
}

/// Outcome summary.
#[derive(Debug, Default)]
pub struct MigrateReport {
    pub days_written: usize,
    pub days_skipped: usize,
    pub contracts_files_scanned: usize,
    pub bars_total: u64,
    pub expiries: Vec<NaiveDate>,
}

// ---- per-shard fixed record (39 bytes) -------------------------------------
const REC_LEN: usize = 39;

fn enc_rec(out: &mut [u8; REC_LEN], date_days: i32, bar: u16, opt: u8, expiry_days: i32, b: &RawBar, strike_x100: i64) {
    out[0..4].copy_from_slice(&date_days.to_le_bytes());
    out[4..6].copy_from_slice(&bar.to_le_bytes());
    out[6] = opt;
    out[7..11].copy_from_slice(&expiry_days.to_le_bytes());
    out[11..19].copy_from_slice(&strike_x100.to_le_bytes());
    out[19..23].copy_from_slice(&b.open.to_le_bytes());
    out[23..27].copy_from_slice(&b.high.to_le_bytes());
    out[27..31].copy_from_slice(&b.low.to_le_bytes());
    out[31..35].copy_from_slice(&b.close.to_le_bytes());
    out[35..39].copy_from_slice(&b.volume.to_le_bytes());
}

struct DecRec {
    date_days: i32,
    bar: u16,
    opt: u8,
    expiry_days: i32,
    strike_x100: i64,
    bar_data: Bar,
}

fn dec_rec(r: &[u8; REC_LEN]) -> DecRec {
    let i32a = |o: usize| i32::from_le_bytes([r[o], r[o + 1], r[o + 2], r[o + 3]]);
    let mut s = [0u8; 8];
    s.copy_from_slice(&r[11..19]);
    DecRec {
        date_days: i32a(0),
        bar: u16::from_le_bytes([r[4], r[5]]),
        opt: r[6],
        expiry_days: i32a(7),
        strike_x100: i64::from_le_bytes(s),
        bar_data: Bar {
            open: i32a(19),
            high: i32a(23),
            low: i32a(27),
            close: i32a(31),
            volume: i32a(35),
        },
    }
}

// ---- candidate file collection (union with primary precedence) -------------
struct Candidate {
    path: PathBuf,
    expiry_days: i32,
    strike_x100: i64,
    opt: OptType,
}

fn collect_contract_files(
    dirs: &[PathBuf],
    symbol: &str,
    from: NaiveDate,
) -> anyhow::Result<Vec<Candidate>> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for dir in dirs {
        let rd = match std::fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(e) => {
                tracing::warn!("skipping options dir {}: {e}", dir.display());
                continue;
            }
        };
        for ent in rd.flatten() {
            let fname = ent.file_name().to_string_lossy().to_string();
            let cn = match parse_contract_filename(&fname) {
                Some(c) => c,
                None => continue,
            };
            if cn.symbol != symbol {
                continue;
            }
            let expiry = match parse_expiry_token(&cn.expiry_token) {
                Some(d) => d,
                None => continue,
            };
            if expiry < from {
                continue; // expired before the window
            }
            if !seen.insert(fname) {
                continue; // already taken from a higher-priority dir
            }
            out.push(Candidate {
                path: ent.path(),
                expiry_days: to_days(expiry),
                strike_x100: cn.strike_x100,
                opt: cn.opt_type,
            });
        }
    }
    Ok(out)
}

fn shard_path(shard_dir: &Path, ym: (i32, u32)) -> PathBuf {
    shard_dir.join(format!("{:04}-{:02}.bin", ym.0, ym.1))
}

/// Run the migration. Streams the source, builds one `ITDS2` snapshot per day.
pub fn run_migration(cfg: &MigrateConfig) -> anyhow::Result<MigrateReport> {
    anyhow::ensure!(cfg.from <= cfg.to, "from must be <= to");
    let symbol_dir = cfg.data_dir.join(&cfg.symbol);
    let snap_dir = symbol_dir.join("snapshots");
    let shard_dir = symbol_dir.join(".shards");
    std::fs::create_dir_all(&snap_dir)?;
    std::fs::create_dir_all(&shard_dir)?;
    let manifest = Manifest::open(&cfg.data_dir)?;

    let mut report = MigrateReport::default();

    // ---- Phase A: stream contract files → per-month shards ----
    let candidates = collect_contract_files(&cfg.options_dirs, &cfg.symbol, cfg.from)?;
    report.contracts_files_scanned = candidates.len();
    tracing::info!(
        "phase A: scanning {} contract files for {} [{}..{}]",
        candidates.len(),
        cfg.symbol,
        cfg.from,
        cfg.to
    );

    // Parallel scan: each file streams once, buffers its records per month
    // locally, then appends to the shared month-shard writers under one lock per
    // (file, month). Memory bounded to one contract's records at a time.
    let writers: Mutex<HashMap<(i32, u32), BufWriter<File>>> = Mutex::new(HashMap::new());
    let bars = AtomicU64::new(0);
    let scanned = AtomicU64::new(0);
    let n = candidates.len();
    candidates.par_iter().for_each(|cand| {
        let opt_u8 = cand.opt.as_u8();
        let mut local: HashMap<(i32, u32), Vec<u8>> = HashMap::new();
        let mut rec = [0u8; REC_LEN];
        let res = for_each_bar_file(&cand.path, cfg.from, cfg.to, |b: RawBar| {
            enc_rec(&mut rec, to_days(b.date), b.bar, opt_u8, cand.expiry_days, &b, cand.strike_x100);
            local.entry(year_month(b.date)).or_default().extend_from_slice(&rec);
        });
        if let Err(e) = res {
            tracing::warn!("  failed reading {}: {e}", cand.path.display());
        }
        let mut local_bars = 0u64;
        {
            let mut w = writers.lock().unwrap();
            for (ym, buf) in local {
                local_bars += (buf.len() / REC_LEN) as u64;
                let wr = w.entry(ym).or_insert_with(|| {
                    BufWriter::with_capacity(
                        1 << 20,
                        File::create(shard_path(&shard_dir, ym)).expect("create shard"),
                    )
                });
                wr.write_all(&buf).expect("write shard");
            }
        }
        bars.fetch_add(local_bars, Ordering::Relaxed);
        let s = scanned.fetch_add(1, Ordering::Relaxed) + 1;
        if s % 2000 == 0 {
            tracing::info!("  scanned {}/{} files", s, n);
        }
    });
    report.bars_total = bars.load(Ordering::Relaxed);
    for (_, mut w) in writers.into_inner().unwrap() {
        w.flush()?;
    }

    // ---- spot: stream once into a per-day OHLC map (small) ----
    let mc = cfg.minute_count as usize;
    let mut spot_by_day: HashMap<i32, Vec<i32>> = HashMap::new();
    let spot_kept = for_each_bar_file(&cfg.spot_file, cfg.from, cfg.to, |b: RawBar| {
        let day = spot_by_day
            .entry(to_days(b.date))
            .or_insert_with(|| vec![crate::snapshot::MISSING; mc * 4]);
        let i = b.bar as usize * 4;
        if i + 3 < day.len() {
            day[i] = b.open;
            day[i + 1] = b.high;
            day[i + 2] = b.low;
            day[i + 3] = b.close;
        }
    });
    match spot_kept {
        Ok(n) => tracing::info!("spot: {} bars across {} days", n, spot_by_day.len()),
        Err(e) => tracing::warn!("spot file {} unreadable: {e}", cfg.spot_file.display()),
    }

    // ---- Phase B: per month, group shard by day → ITDS2 ----
    let mut all_expiries: BTreeSet<i32> = BTreeSet::new();
    let now = Utc::now().to_rfc3339();

    for ym in months_between(cfg.from, cfg.to) {
        let sp = shard_path(&shard_dir, ym);
        let f = match File::open(&sp) {
            Ok(f) => f,
            Err(_) => continue, // no data for this month
        };
        let mut r = BufReader::with_capacity(1 << 20, f);
        let mut builders: HashMap<i32, DaySnapshotBuilder> = HashMap::new();
        let mut buf = [0u8; REC_LEN];
        loop {
            match r.read_exact(&mut buf) {
                Ok(()) => {}
                Err(ref e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(e.into()),
            }
            let d = dec_rec(&buf);
            all_expiries.insert(d.expiry_days);
            let bld = builders.entry(d.date_days).or_insert_with(|| {
                DaySnapshotBuilder::new(&cfg.symbol, d.date_days, cfg.minute_count, SESSION_START_MIN)
            });
            let opt = OptType::from_u8(d.opt).unwrap_or(OptType::Ce);
            bld.set_contract(d.expiry_days, d.strike_x100, opt, d.bar, d.bar_data);
        }

        // Write each day's snapshot.
        let mut days: Vec<i32> = builders.keys().copied().collect();
        days.sort_unstable();
        for day in days {
            let date = from_days(day);
            let date_iso = date.format("%Y-%m-%d").to_string();
            if !cfg.force && manifest.is_done(&cfg.symbol, &date_iso) {
                report.days_skipped += 1;
                continue;
            }
            let mut bld = builders.remove(&day).unwrap();
            // attach spot
            if let Some(spot) = spot_by_day.get(&day) {
                for bar in 0..cfg.minute_count {
                    let i = bar as usize * 4;
                    if spot[i] != crate::snapshot::MISSING {
                        bld.set_spot(bar, spot[i], spot[i + 1], spot[i + 2], spot[i + 3]);
                    }
                }
            }
            let bytes = bld.to_bytes();
            let sha = {
                let mut h = Sha256::new();
                h.update(&bytes);
                format!("{:x}", h.finalize())
            };
            let out_path = snap_dir.join(format!("{date_iso}.its2"));
            write_atomic(&out_path, &bytes)?;
            manifest.record(
                &cfg.symbol,
                &date_iso,
                &out_path.to_string_lossy(),
                bld.contract_count(),
                0,
                &sha,
                &now,
            )?;
            report.days_written += 1;
        }
        // shard no longer needed
        let _ = std::fs::remove_file(&sp);
    }
    let _ = std::fs::remove_dir(&shard_dir);

    // ---- expiries.json (stable idx by date) ----
    // A partial-range migrate must not clobber expiries discovered by earlier
    // runs outside [from, to] — union with whatever's already on disk before
    // writing back (a plain overwrite here previously wiped out-of-range
    // history on every incremental/--force re-run).
    let exp_path = symbol_dir.join("expiries.json");
    if let Ok(existing) = std::fs::read(&exp_path) {
        if let Ok(old_map) = serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&existing) {
            for v in old_map.values() {
                if let Some(s) = v.as_str() {
                    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
                        all_expiries.insert(to_days(d));
                    }
                }
            }
        }
    }
    report.expiries = all_expiries.iter().map(|d| from_days(*d)).collect();
    let map: serde_json::Map<String, serde_json::Value> = report
        .expiries
        .iter()
        .enumerate()
        .map(|(i, d)| (i.to_string(), serde_json::Value::String(d.format("%Y-%m-%d").to_string())))
        .collect();
    std::fs::write(&exp_path, serde_json::to_vec_pretty(&map)?)?;

    tracing::info!(
        "done: {} days written, {} skipped, {} expiries, {} bars",
        report.days_written,
        report.days_skipped,
        report.expiries.len(),
        report.bars_total
    );
    Ok(report)
}

/// Ingest an index-only spot series (no options) into spot-only `ITDS2`
/// snapshots — used for overlay indices like `NIFTYMIDCAP100`. The engine's
/// overlay reads `spot_bar` from these.
pub fn migrate_index_spot(
    symbol: &str,
    spot_file: &Path,
    from: NaiveDate,
    to: NaiveDate,
    data_dir: &Path,
    minute_count: u16,
    force: bool,
) -> anyhow::Result<usize> {
    let symbol_dir = data_dir.join(symbol);
    let snap_dir = symbol_dir.join("snapshots");
    std::fs::create_dir_all(&snap_dir)?;
    let manifest = Manifest::open(data_dir)?;
    let mc = minute_count as usize;

    let mut by_day: HashMap<i32, Vec<i32>> = HashMap::new();
    let kept = for_each_bar_file(spot_file, from, to, |b: RawBar| {
        let day = by_day
            .entry(to_days(b.date))
            .or_insert_with(|| vec![crate::snapshot::MISSING; mc * 4]);
        let i = b.bar as usize * 4;
        if i + 3 < day.len() {
            day[i] = b.open;
            day[i + 1] = b.high;
            day[i + 2] = b.low;
            day[i + 3] = b.close;
        }
    })?;
    tracing::info!("index {symbol}: {kept} spot bars across {} days", by_day.len());

    let now = Utc::now().to_rfc3339();
    let mut days = 0usize;
    let mut sorted: Vec<i32> = by_day.keys().copied().collect();
    sorted.sort_unstable();
    for day in sorted {
        let date = from_days(day);
        let iso = date.format("%Y-%m-%d").to_string();
        if !force && manifest.is_done(symbol, &iso) {
            continue;
        }
        let mut bld = DaySnapshotBuilder::new(symbol, day, minute_count, SESSION_START_MIN);
        let spot = &by_day[&day];
        for bar in 0..minute_count {
            let i = bar as usize * 4;
            if spot[i] != crate::snapshot::MISSING {
                bld.set_spot(bar, spot[i], spot[i + 1], spot[i + 2], spot[i + 3]);
            }
        }
        let bytes = bld.to_bytes();
        let sha = {
            let mut h = Sha256::new();
            h.update(&bytes);
            format!("{:x}", h.finalize())
        };
        let out_path = snap_dir.join(format!("{iso}.its2"));
        write_atomic(&out_path, &bytes)?;
        manifest.record(symbol, &iso, &out_path.to_string_lossy(), 0, 0, &sha, &now)?;
        days += 1;
    }
    // Index has no options → empty expiry map (keeps DataStore::open happy).
    std::fs::write(symbol_dir.join("expiries.json"), b"{}")?;
    tracing::info!("index {symbol}: {days} spot-only snapshots written");
    Ok(days)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let tmp = path.with_extension("its2.tmp");
    {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::SnapshotReader;
    use crate::types::BARS_PER_DAY;

    #[test]
    fn parses_contract_names() {
        let c = parse_contract_filename("NIFTY01AUG2421750CE.csv").unwrap();
        assert_eq!(c.symbol, "NIFTY");
        assert_eq!(c.expiry_token, "01AUG24");
        assert_eq!(c.strike_x100, 2_175_000);
        assert_eq!(c.opt_type, OptType::Ce);

        let m = parse_contract_filename("MIDCPNIFTY01APR2410000PE.csv").unwrap();
        assert_eq!(m.symbol, "MIDCPNIFTY");
        assert_eq!(m.expiry_token, "01APR24");
        assert_eq!(m.strike_x100, 1_000_000);
        assert_eq!(m.opt_type, OptType::Pe);
    }

    #[test]
    fn rejects_non_contracts() {
        assert!(parse_contract_filename("GlobalDataFeed Date Wise Data").is_none());
        assert!(parse_contract_filename("README.txt").is_none());
        assert!(parse_contract_filename("NIFTY 50.csv").is_none());
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let pid = std::process::id();
        let n = to_days(Utc::now().date_naive());
        let p = std::env::temp_dir().join(format!("idata_mig_{tag}_{pid}_{n}"));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn write_csv(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    const HDR: &str =
        "Ticker,Date,Time,Expiry Date,Open,High,Low,Close,Volume,Open Interest,Padding Flag\n";

    #[test]
    fn end_to_end_migration() {
        let root = tmp_dir("e2e");
        let opt_dir = root.join("src_options");
        let data_dir = root.join("store");

        // Two contracts on expiry 30-Jan-2025, one trade day 2025-01-29.
        write_csv(
            &opt_dir.join("NIFTY30JAN2523000CE.csv"),
            &format!(
                "{HDR}\
NIFTY30JAN2523000CE.NFO,2025-01-29,09:15:00,2025-01-30,100.0,101.0,99.0,100.5,500,10,0\n\
NIFTY30JAN2523000CE.NFO,2025-01-29,09:16:00,2025-01-30,100.5,102.0,100.0,101.5,300,10,0\n\
NIFTY30JAN2523000CE.NFO,2025-01-29,09:00:00,2025-01-30,100.0,100.0,100.0,100.0,0,0,1\n"
            ),
        );
        write_csv(
            &opt_dir.join("NIFTY30JAN2523000PE.csv"),
            &format!(
                "{HDR}\
NIFTY30JAN2523000PE.NFO,2025-01-29,09:15:00,2025-01-30,80.0,81.0,79.0,80.5,400,10,0\n"
            ),
        );
        // Spot file.
        write_csv(
            &root.join("NIFTY 50.csv"),
            &format!(
                "{HDR}\
NIFTY 50,2025-01-29,09:15:00,,23010.0,23020.0,23000.0,23015.0,0,0,0\n"
            ),
        );

        let cfg = MigrateConfig {
            symbol: "NIFTY".into(),
            from: NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
            to: NaiveDate::from_ymd_opt(2025, 1, 31).unwrap(),
            data_dir: data_dir.clone(),
            options_dirs: vec![opt_dir.clone()],
            spot_file: root.join("NIFTY 50.csv"),
            minute_count: BARS_PER_DAY,
            force: true,
        };
        let rep = run_migration(&cfg).unwrap();
        assert_eq!(rep.days_written, 1);
        assert_eq!(rep.expiries, vec![NaiveDate::from_ymd_opt(2025, 1, 30).unwrap()]);

        // Read it back.
        let snap = data_dir.join("NIFTY/snapshots/2025-01-29.its2");
        let r = SnapshotReader::open(&snap).unwrap();
        // Two distinct contracts: CE@23000 (2 bars) and PE@23000 (1 bar).
        assert_eq!(r.contract_count(), 2);
        let exp = to_days(NaiveDate::from_ymd_opt(2025, 1, 30).unwrap());
        assert_eq!(r.strikes_for(exp), &[2_300_000]);
        let ce = r.contract_bar(exp, 2_300_000, OptType::Ce, 0).unwrap();
        assert_eq!(ce.close, 10050); // 100.50
        let ce2 = r.contract_bar(exp, 2_300_000, OptType::Ce, 1).unwrap();
        assert_eq!(ce2.high, 10200);
        // padding 09:00 row excluded → no bar before 09:15
        assert_eq!(r.spot_bar(0), Some([2_301_000, 2_302_000, 2_300_000, 2_301_500]));

        // expiries.json written.
        let ej = std::fs::read_to_string(data_dir.join("NIFTY/expiries.json")).unwrap();
        assert!(ej.contains("2025-01-30"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
