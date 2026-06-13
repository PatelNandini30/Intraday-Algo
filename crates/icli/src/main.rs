//! `intraday` — headless CLI for migrate / backtest / optimize.
//!
//! Initial test scope (per user): ingest ONE YEAR, 2025-01-01 → 2026, of
//! complete NIFTY + Midcap data. Full history from 2019 comes later (will need
//! the `GlobalDataFeed Date Wise Data` source, which predates the per-contract
//! CSVs that start 2023-09-28).

use clap::{Parser, Subcommand};

/// Default ingest window for the first test iteration.
const DEFAULT_FROM: &str = "2025-01-01";
const DEFAULT_TO: &str = "2026-12-31";

/// Default local data root (separate from the EOD app).
const DEFAULT_DATA_DIR: &str = "/data/intraday";

#[derive(Parser)]
#[command(name = "intraday", version, about = "Pure-Rust intraday backtester")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Migrate SMB CSVs into the local store (Parquet + ITDS2 snapshots).
    Migrate {
        /// Symbol to ingest (e.g. NIFTY, MIDCPNIFTY).
        #[arg(long, default_value = "NIFTY")]
        symbol: String,
        /// Inclusive start date (YYYY-MM-DD).
        #[arg(long, default_value = DEFAULT_FROM)]
        from: String,
        /// Inclusive end date (YYYY-MM-DD).
        #[arg(long, default_value = DEFAULT_TO)]
        to: String,
        /// Local data root.
        #[arg(long, default_value = DEFAULT_DATA_DIR)]
        data_dir: String,
        /// Primary options dir (authoritative).
        #[arg(long)]
        options_dir: Option<String>,
        /// Fallback options dir (union; supplies 06FEB25 etc.).
        #[arg(long)]
        fallback_dir: Option<String>,
        /// Real spot/index CSV.
        #[arg(long)]
        spot_file: Option<String>,
    },
    /// Run a single backtest from a strategy JSON file.
    Backtest {
        #[arg(long)]
        strategy: String,
        #[arg(long, default_value = DEFAULT_DATA_DIR)]
        data_dir: String,
    },
    /// Run a parameter-sweep optimization from a spec JSON file.
    Optimize {
        #[arg(long)]
        spec: String,
        #[arg(long, default_value = DEFAULT_DATA_DIR)]
        data_dir: String,
    },
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Migrate {
            symbol,
            from,
            to,
            data_dir,
            ..
        } => {
            tracing::info!(%symbol, %from, %to, %data_dir, "migrate: not yet implemented (Phase 1)");
            anyhow::bail!("migrate not yet implemented — Phase 1 in progress");
        }
        Cmd::Backtest { .. } => anyhow::bail!("backtest not yet implemented — Phase 2"),
        Cmd::Optimize { .. } => anyhow::bail!("optimize not yet implemented — Phase 6"),
    }
}
