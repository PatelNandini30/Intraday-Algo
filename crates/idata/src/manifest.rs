//! Ingest manifest — a tiny embedded SQLite DB (WAL) recording which trading
//! days have been built, for idempotent re-runs. This is the only "database" in
//! the system; market data never goes in it.

use std::path::Path;

use rusqlite::Connection;

pub struct Manifest {
    conn: Connection,
}

impl Manifest {
    /// Open (creating if needed) the manifest at `<data_dir>/_manifest.sqlite`.
    pub fn open(data_dir: &Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(data_dir)?;
        let conn = Connection::open(data_dir.join("_manifest.sqlite"))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS ingest (
                 symbol         TEXT NOT NULL,
                 trade_date     TEXT NOT NULL,
                 snapshot_path  TEXT NOT NULL,
                 contract_count INTEGER NOT NULL,
                 bar_count      INTEGER NOT NULL,
                 sha256         TEXT NOT NULL,
                 ingested_at    TEXT NOT NULL,
                 PRIMARY KEY (symbol, trade_date)
             );",
        )?;
        Ok(Manifest { conn })
    }

    /// Whether a (symbol, trade_date ISO) day is already recorded.
    pub fn is_done(&self, symbol: &str, trade_date: &str) -> bool {
        self.conn
            .query_row(
                "SELECT 1 FROM ingest WHERE symbol=?1 AND trade_date=?2",
                rusqlite::params![symbol, trade_date],
                |_| Ok(()),
            )
            .is_ok()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &self,
        symbol: &str,
        trade_date: &str,
        snapshot_path: &str,
        contract_count: usize,
        bar_count: u64,
        sha256: &str,
        ingested_at: &str,
    ) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO ingest
             (symbol, trade_date, snapshot_path, contract_count, bar_count, sha256, ingested_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                symbol,
                trade_date,
                snapshot_path,
                contract_count as i64,
                bar_count as i64,
                sha256,
                ingested_at
            ],
        )?;
        Ok(())
    }

    pub fn day_count(&self, symbol: &str) -> i64 {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM ingest WHERE symbol=?1",
                rusqlite::params![symbol],
                |r| r.get(0),
            )
            .unwrap_or(0)
    }
}
