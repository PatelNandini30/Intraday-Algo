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
pub mod dates;
pub mod calendar;
pub mod csvio;
pub mod manifest;

// Data-store modules.
pub mod snapshot;
pub mod parquet_store;
pub mod daily_close;
pub mod loader;
pub mod migrate;

pub use calendar::{ExpiryCalendar, ExpiryKind, TradingCalendar};
pub use loader::DataStore;
pub use manifest::Manifest;
pub use migrate::{migrate_index_spot, run_migration, MigrateConfig, MigrateReport};
pub use snapshot::{Bar, DaySnapshotBuilder, SnapshotReader};
pub use types::{OptType, PosSide, Px, BARS_PER_DAY, SESSION_END_MIN, SESSION_START_MIN};
