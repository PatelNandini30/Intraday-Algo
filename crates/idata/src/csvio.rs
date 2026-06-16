//! Streaming readers for the Zerodha source CSVs.
//!
//! Header (both per-contract options and the spot file):
//! `Ticker,Date,Time,Expiry Date,Open,High,Low,Close,Volume,Open Interest,Padding Flag`.
//! Rows are streamed one at a time (memory-bounded); `Padding Flag == 1` rows are
//! skipped, as are rows outside `[from, to]` or the trading session.

use std::io::Read;
use std::path::Path;

use chrono::NaiveDate;

use crate::dates::parse_iso;
use crate::types::{clock_to_min, session_bar_index, Px};

/// A parsed, kept bar from a source CSV (prices `*100`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawBar {
    pub date: NaiveDate,
    /// Session bar index (0 = 09:15).
    pub bar: u16,
    pub open: i32,
    pub high: i32,
    pub low: i32,
    pub close: i32,
    pub volume: i32,
}

fn col_idx(headers: &csv::StringRecord, name: &str) -> Option<usize> {
    headers
        .iter()
        .position(|h| h.trim().eq_ignore_ascii_case(name))
}

/// Resolve a column by any of several accepted header names (first match wins).
/// Tolerates source-format drift, e.g. Breezeapi cleaned CSVs name the volume
/// column "Contracts" and the padding column "PaddingFlag" (no space).
fn col_idx_any(headers: &csv::StringRecord, names: &[&str]) -> Option<usize> {
    names.iter().find_map(|n| col_idx(headers, n))
}

/// Column positions resolved from the header (tolerant of column-order drift).
struct Cols {
    date: usize,
    time: usize,
    open: usize,
    high: usize,
    low: usize,
    close: usize,
    volume: usize,
    padding: Option<usize>,
}

impl Cols {
    fn resolve(h: &csv::StringRecord) -> anyhow::Result<Self> {
        Ok(Cols {
            date: col_idx(h, "Date").ok_or_else(|| anyhow::anyhow!("missing Date column"))?,
            time: col_idx(h, "Time").ok_or_else(|| anyhow::anyhow!("missing Time column"))?,
            open: col_idx(h, "Open").ok_or_else(|| anyhow::anyhow!("missing Open column"))?,
            high: col_idx(h, "High").ok_or_else(|| anyhow::anyhow!("missing High column"))?,
            low: col_idx(h, "Low").ok_or_else(|| anyhow::anyhow!("missing Low column"))?,
            close: col_idx(h, "Close").ok_or_else(|| anyhow::anyhow!("missing Close column"))?,
            volume: col_idx_any(h, &["Volume", "Contracts"])
                .ok_or_else(|| anyhow::anyhow!("missing Volume column"))?,
            padding: col_idx_any(h, &["Padding Flag", "PaddingFlag"]),
        })
    }
}

#[inline]
fn px(s: &str) -> Option<i32> {
    let v: f64 = s.trim().parse().ok()?;
    Some(Px::from_f64(v).0 as i32)
}

/// Stream a source CSV from any reader, invoking `f` for each kept bar.
pub fn for_each_bar<R: Read, F: FnMut(RawBar)>(
    rdr: R,
    from: NaiveDate,
    to: NaiveDate,
    mut f: F,
) -> anyhow::Result<u64> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(true)
        .from_reader(rdr);
    let headers = reader.headers()?.clone();
    let cols = Cols::resolve(&headers)?;

    let mut kept = 0u64;
    let mut rec = csv::StringRecord::new();
    while reader.read_record(&mut rec)? {
        // padding filter
        if let Some(pi) = cols.padding {
            if rec.get(pi).map(|v| v.trim()) == Some("1") {
                continue;
            }
        }
        let date = match rec.get(cols.date).and_then(parse_iso) {
            Some(d) => d,
            None => continue,
        };
        if date < from || date > to {
            continue;
        }
        let minute = match rec.get(cols.time).and_then(clock_to_min) {
            Some(m) => m,
            None => continue,
        };
        let bar = match session_bar_index(minute) {
            Some(b) => b,
            None => continue, // pre-open / post-close (e.g. legacy 09:00 rows)
        };
        let (o, h, l, c) = match (
            rec.get(cols.open).and_then(px),
            rec.get(cols.high).and_then(px),
            rec.get(cols.low).and_then(px),
            rec.get(cols.close).and_then(px),
        ) {
            (Some(o), Some(h), Some(l), Some(c)) => (o, h, l, c),
            _ => continue,
        };
        let volume = rec
            .get(cols.volume)
            .and_then(|s| s.trim().parse::<f64>().ok())
            .map(|v| v as i32)
            .unwrap_or(0);
        f(RawBar { date, bar, open: o, high: h, low: l, close: c, volume });
        kept += 1;
    }
    Ok(kept)
}

/// Convenience wrapper over a file path.
pub fn for_each_bar_file<F: FnMut(RawBar)>(
    path: &Path,
    from: NaiveDate,
    to: NaiveDate,
    f: F,
) -> anyhow::Result<u64> {
    let file = std::fs::File::open(path)?;
    let buf = std::io::BufReader::with_capacity(1 << 20, file);
    for_each_bar(buf, from, to, f)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Ticker,Date,Time,Expiry Date,Open,High,Low,Close,Volume,Open Interest,Padding Flag\n\
NIFTY26DEC2424000CE.NFO,2024-12-20,09:15:00,2024-12-26,500.0,505.5,498.0,503.0,1500,9495950,0\n\
NIFTY26DEC2424000CE.NFO,2024-12-20,09:16:00,2024-12-26,503.0,504.0,500.0,501.0,200,9495950,0\n\
NIFTY26DEC2424000CE.NFO,2024-12-20,09:00:00,2024-12-26,500.0,500.0,500.0,500.0,0,0,1\n\
NIFTY26DEC2424000CE.NFO,2024-12-26,15:30:00,2024-12-26,0.05,0.05,0.05,0.05,12675,9495950,1\n";

    #[test]
    fn parses_and_filters() {
        let from = NaiveDate::from_ymd_opt(2024, 12, 1).unwrap();
        let to = NaiveDate::from_ymd_opt(2024, 12, 31).unwrap();
        let mut bars = Vec::new();
        let kept = for_each_bar(SAMPLE.as_bytes(), from, to, |b| bars.push(b)).unwrap();
        // 2 kept: the two 09:15/09:16 real bars. The 09:00 row is pre-open AND
        // padding; the 15:30 row is padding → both skipped.
        assert_eq!(kept, 2);
        assert_eq!(bars[0].bar, 0); // 09:15
        assert_eq!(bars[0].close, 50300); // 503.00 * 100
        assert_eq!(bars[0].volume, 1500);
        assert_eq!(bars[1].bar, 1); // 09:16
    }

    #[test]
    fn date_range_excludes() {
        let from = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
        let to = NaiveDate::from_ymd_opt(2025, 12, 31).unwrap();
        let mut n = 0;
        let kept = for_each_bar(SAMPLE.as_bytes(), from, to, |_| n += 1).unwrap();
        assert_eq!(kept, 0); // all sample rows are in 2024
    }
}
