//! Cold-tier full-chain Parquet store (one file per symbol/trading-day),
//! `i64 = value*100` columns, ZSTD-compressed. Read on demand for far-strike /
//! premium-based selection and to (re)build `ITDS2` snapshots.
//!
//! TODO(Phase 1): writer (from streamed CSV rows) + reader (Arrow record
//! batches) with the schema: ts_min, expiry_idx, strike_x100, opt_type,
//! open/high/low/close_x100, volume, oi.

/// On-disk relative path for a day's option Parquet under a symbol root.
pub fn day_options_path(year: i32, month: u32, date_iso: &str) -> String {
    format!("options/year={year}/month={month:02}/{date_iso}.parquet")
}
