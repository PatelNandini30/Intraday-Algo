//! `idata` — data layer for the intraday backtester.
//!
//! Responsibilities: ingest the Zerodha SMB CSVs into a local columnar store
//! (full-chain Parquet + `ITDS2` mmap day-snapshots), derive the expiry &
//! trading-day calendars from the data itself (no external feed), and serve
//! memory-bounded, mmap-backed day views to the engine.
//!
//! OOM-safety (see PLAN): market data is read-only file-backed `mmap` (Layer 1)
//! and all ingestion/serving is streaming/day-at-a-time (Layer 2).

pub mod types;
pub mod calendar;

// Data-store modules (filled in over Phase 1).
pub mod snapshot;
pub mod parquet_store;
pub mod loader;
pub mod migrate;

pub use types::{OptType, PosSide, Px, BARS_PER_DAY, SESSION_START_MIN, SESSION_END_MIN};
pub use calendar::{ExpiryCalendar, ExpiryKind, TradingCalendar};
