//! `intraday` — headless CLI for migrate / backtest / optimize.
//!
//! Initial test scope (per user): ingest ONE YEAR, 2025-01-01 → 2026, of
//! complete NIFTY + Midcap data. Full history from 2019 comes later (will need
//! the `GlobalDataFeed Date Wise Data` source, which predates the per-contract
//! CSVs that start 2023-09-28).

use std::path::PathBuf;

use clap::{Parser, Subcommand};

/// Default ingest window for the first test iteration.
const DEFAULT_FROM: &str = "2025-01-01";
const DEFAULT_TO: &str = "2026-12-31";

/// Default local data root (separate from the EOD app).
const DEFAULT_DATA_DIR: &str = "/data/intraday";

/// GVFS-mounted Zerodha SMB share root (verified this session).
const SMB_BASE: &str =
    "/run/user/1000/gvfs/smb-share:server=192.168.4.50,share=share";

fn default_primary_options(symbol: &str) -> PathBuf {
    PathBuf::from(format!(
        "{SMB_BASE}/AAKASH/zerodha-data-processed/NFO_PREPARED/INDICES-OPTION/{symbol}"
    ))
}

fn default_fallback_options(symbol: &str) -> PathBuf {
    PathBuf::from(format!(
        "{SMB_BASE}/Manan Pujara/Breezeapi data/cleaned_csvs/Zerodha/{symbol}"
    ))
}

fn default_spot_file(symbol: &str) -> PathBuf {
    let base = format!("{SMB_BASE}/AAKASH/zerodha-data-processed");
    let name = match symbol {
        "MIDCPNIFTY" => "NIFTYMIDSELECT.csv",
        _ => "NIFTY 50.csv",
    };
    PathBuf::from(format!("{base}/{name}"))
}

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
        /// Rebuild days even if already in the manifest.
        #[arg(long, default_value_t = false)]
        force: bool,
    },
    /// Run a single backtest from a strategy JSON file.
    Backtest {
        #[arg(long)]
        strategy: String,
        #[arg(long, default_value = DEFAULT_DATA_DIR)]
        data_dir: String,
        #[arg(long, default_value = DEFAULT_FROM)]
        from: String,
        #[arg(long, default_value = DEFAULT_TO)]
        to: String,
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
            options_dir,
            fallback_dir,
            spot_file,
            force,
        } => {
            let from_d = idata::dates::parse_iso(&from)
                .ok_or_else(|| anyhow::anyhow!("bad --from date: {from}"))?;
            let to_d = idata::dates::parse_iso(&to)
                .ok_or_else(|| anyhow::anyhow!("bad --to date: {to}"))?;

            let primary = options_dir
                .map(PathBuf::from)
                .unwrap_or_else(|| default_primary_options(&symbol));
            let fallback = fallback_dir
                .map(PathBuf::from)
                .unwrap_or_else(|| default_fallback_options(&symbol));
            let spot = spot_file
                .map(PathBuf::from)
                .unwrap_or_else(|| default_spot_file(&symbol));

            tracing::info!(
                "migrate {symbol} {from}..{to}\n  primary:  {}\n  fallback: {}\n  spot:     {}\n  store:    {}",
                primary.display(), fallback.display(), spot.display(), data_dir
            );

            let cfg = idata::MigrateConfig {
                symbol: symbol.clone(),
                from: from_d,
                to: to_d,
                data_dir: PathBuf::from(&data_dir),
                options_dirs: vec![primary, fallback],
                spot_file: spot,
                minute_count: idata::BARS_PER_DAY,
                force,
            };
            let rep = idata::run_migration(&cfg)?;
            println!(
                "migrate done: {} days written, {} skipped, {} expiries, {} bars, {} contract files scanned",
                rep.days_written,
                rep.days_skipped,
                rep.expiries.len(),
                rep.bars_total,
                rep.contracts_files_scanned
            );
            Ok(())
        }
        Cmd::Backtest {
            strategy,
            data_dir,
            from,
            to,
        } => {
            let from_d = idata::dates::parse_iso(&from)
                .ok_or_else(|| anyhow::anyhow!("bad --from: {from}"))?;
            let to_d =
                idata::dates::parse_iso(&to).ok_or_else(|| anyhow::anyhow!("bad --to: {to}"))?;
            let text = std::fs::read_to_string(&strategy)?;
            let strat: iengine::Strategy = serde_json::from_str(&text)?;
            let store = idata::DataStore::open(std::path::Path::new(&data_dir), &strat.symbol)?;
            let res = iengine::run_backtest(&store, &strat, from_d, to_d)?;

            let mut total_rupees = 0.0f64;
            let mut total_points = 0i64;
            for r in &res.rows {
                total_points += r.net_pnl_x100;
                total_rupees += (r.net_pnl_x100 as f64 / 100.0) * r.qty as f64;
            }
            println!(
                "backtest {} {}..{}: {} legs across trades, {} skipped",
                strat.symbol, from, to, res.rows.len(), res.skipped
            );
            println!(
                "total P&L: {:.2} points, ₹{:.2}",
                total_points as f64 / 100.0,
                total_rupees
            );
            for r in res.rows.iter().take(12) {
                println!(
                    "  T{:>3} L{} {:?} {:?} {} @ {} entry {} {:.2} -> exit {} {:.2}  spot {:.2}  net {:.2}",
                    r.trade_id,
                    r.leg_id,
                    r.side,
                    r.opt,
                    r.strike_x100 / 100,
                    r.expiry,
                    r.entry_date,
                    r.entry_x100 as f64 / 100.0,
                    r.exit_date,
                    r.exit_x100 as f64 / 100.0,
                    r.entry_spot_x100 as f64 / 100.0,
                    r.net_pnl_x100 as f64 / 100.0,
                );
            }
            Ok(())
        }
        Cmd::Optimize { .. } => anyhow::bail!("optimize not yet implemented — Phase 6"),
    }
}
