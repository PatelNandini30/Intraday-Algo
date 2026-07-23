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
        /// Additional options dirs unioned in after primary+fallback (e.g. a
        /// pre-2023 GlobalDataFeed source), lowest priority, repeatable.
        #[arg(long)]
        extra_dir: Vec<String>,
        /// Real spot/index CSV.
        #[arg(long)]
        spot_file: Option<String>,
        /// Rebuild days even if already in the manifest.
        #[arg(long, default_value_t = false)]
        force: bool,
    },
    /// Migrate an index-only spot series (no options) -> spot-only snapshots.
    MigrateIndex {
        #[arg(long)]
        symbol: String,
        #[arg(long)]
        spot_file: String,
        #[arg(long, default_value = DEFAULT_FROM)]
        from: String,
        #[arg(long, default_value = DEFAULT_TO)]
        to: String,
        #[arg(long, default_value = DEFAULT_DATA_DIR)]
        data_dir: String,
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
        /// Optional path to write an .xlsx workbook (Trade Sheet + Summary).
        #[arg(long)]
        xlsx: Option<String>,
        /// Enable the NIFTY+Midcap combined overlay.
        #[arg(long, default_value_t = false)]
        midcap_overlay: bool,
        /// Midcap index symbol in the store.
        #[arg(long, default_value = "MIDCPNIFTY")]
        midcap_symbol: String,
        /// Midcap overlay mode: spot | hypothetical.
        #[arg(long, default_value = "spot")]
        midcap_mode: String,
        /// Midcap overlay position: sell | buy.
        #[arg(long, default_value = "sell")]
        midcap_position: String,
        /// Monthly rollover cost % (hypothetical mode).
        #[arg(long, default_value_t = 0.0)]
        midcap_cost: f64,
    },
    /// Run a parameter-sweep optimization from a spec JSON file.
    Optimize {
        #[arg(long)]
        spec: String,
        #[arg(long, default_value = DEFAULT_DATA_DIR)]
        data_dir: String,
        /// Optional ZIP output (master summary + per-combo XLSX).
        #[arg(long)]
        out: Option<String>,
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
            extra_dir,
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
                options_dirs: std::iter::once(primary)
                    .chain(std::iter::once(fallback))
                    .chain(extra_dir.into_iter().map(PathBuf::from))
                    .collect(),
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
        Cmd::MigrateIndex { symbol, spot_file, from, to, data_dir, force } => {
            let from_d = idata::dates::parse_iso(&from).ok_or_else(|| anyhow::anyhow!("bad --from"))?;
            let to_d = idata::dates::parse_iso(&to).ok_or_else(|| anyhow::anyhow!("bad --to"))?;
            let n = idata::migrate_index_spot(
                &symbol,
                std::path::Path::new(&spot_file),
                from_d,
                to_d,
                std::path::Path::new(&data_dir),
                idata::BARS_PER_DAY,
                force,
            )?;
            println!("index migrate {symbol}: {n} spot-only days written");
            Ok(())
        }
        Cmd::Backtest {
            strategy,
            data_dir,
            from,
            to,
            xlsx,
            midcap_overlay,
            midcap_symbol,
            midcap_mode,
            midcap_position,
            midcap_cost,
        } => {
            let from_d = idata::dates::parse_iso(&from)
                .ok_or_else(|| anyhow::anyhow!("bad --from: {from}"))?;
            let to_d =
                idata::dates::parse_iso(&to).ok_or_else(|| anyhow::anyhow!("bad --to: {to}"))?;
            let text = std::fs::read_to_string(&strategy)?;
            let strat: iengine::Strategy = serde_json::from_str(&text)?;
            let store = idata::DataStore::open(std::path::Path::new(&data_dir), &strat.symbol)?;
            let aux = iengine::AuxStores::open(std::path::Path::new(&data_dir), &strat);
            let res = iengine::run_backtest_aux(&store, &strat, from_d, to_d, &aux)?;
            let a = iengine::analyze(&res.rows);
            let s = &a.summary;
            println!(
                "backtest {} {}..{}: {} legs, {} trades, {} skipped",
                strat.symbol, from, to, res.rows.len(), s.num_trades, res.skipped
            );
            println!("total P&L: {:.2} pts  ({:+.2}% NAV)", s.total_pnl, s.total_pnl_pct);
            println!(
                "win {:.1}%  avg win {:+.2}%  avg loss {:.2}%  maxDD {:.2}%  liveDD {:.2}%  CAGR {:.2}%  CAR/MDD {:.2}",
                s.win_pct, s.avg_win_pct, s.avg_loss_pct, s.max_dd_pct, s.live_dd_max, s.cagr, s.car_mdd
            );
            println!("  {:>10} {:>10} {:>9} {:>9} {:>9} {:>9} {:>9}", "entry", "exit", "pnl%", "cum", "dd%", "finalMAE", "liveDD");
            for t in a.trades.iter().take(15) {
                println!(
                    "  {:>10} {:>10} {:>+8.2}% {:>9.2} {:>+8.2}% {:>+8.2}% {:>+8.2}%",
                    t.entry_date, t.exit_date, t.pnl_pct, t.cumulative, t.dd_pct, t.final_mae, t.live_dd
                );
            }
            // Compute the Midcap overlay first (so the workbook can include it).
            let overlay = if midcap_overlay {
                use iengine::{MidcapConfig, MidcapLeg, MidcapMode};
                let mode = if midcap_mode.eq_ignore_ascii_case("hypothetical") {
                    MidcapMode::Hypothetical
                } else {
                    MidcapMode::Spot
                };
                let pos = if midcap_position.eq_ignore_ascii_case("buy") {
                    idata::PosSide::Buy
                } else {
                    idata::PosSide::Sell
                };
                let mstore = idata::DataStore::open(std::path::Path::new(&data_dir), &midcap_symbol)?;
                let cfg = MidcapConfig {
                    symbol: midcap_symbol.clone(),
                    legs: vec![MidcapLeg { mode, position: pos, cost_pct_per_month: midcap_cost }],
                    spot_adjust: None,
                };
                Some((iengine::compute_overlay(&a, &res.rows, &mstore, &cfg), mode, pos))
            } else {
                None
            };

            if let Some(path) = xlsx {
                match &overlay {
                    Some((ov, _, _)) => ireport::write_workbook_overlay(
                        std::path::Path::new(&path), &strat.symbol, &res.rows, &a, ov,
                        &strat.filter.as_ref().map(|f| f.segments.clone()).unwrap_or_default(),
                        &res.skips,
                    )?,
                    None => ireport::write_workbook(
                        std::path::Path::new(&path), &strat.symbol, &res.rows, &a, &res.skips,
                    )?,
                }
                println!("wrote workbook: {path}");
            }

            if let Some((ov, mode, pos)) = &overlay {
                println!();
                println!(
                    "=== NIFTY+{} overlay ({:?} {:?}) ===",
                    midcap_symbol, mode, pos
                );
                println!(
                    "combined total {:+.2}%  maxDD {:.2}%  liveDD {:.2}%",
                    ov.summary.combined_total_pct, ov.summary.combined_max_dd_pct, ov.summary.combined_live_dd_max
                );
                println!("  {:>10} {:>8} {:>8} {:>9} {:>9} {:>9}", "entry", "nifty%", "mid%", "comb%", "combCum", "combLDD");
                for c in ov.trades.iter().take(12) {
                    println!(
                        "  {:>10} {:>+7.2}% {:>+7.2}% {:>+8.2}% {:>9.2} {:>+8.2}%",
                        c.entry_date, c.nifty_pnl_pct, c.midcap_leg_pnl_pct, c.combined_net_pct, c.combined_cumulative, c.combined_live_dd
                    );
                }
            }
            Ok(())
        }
        Cmd::Optimize { spec, data_dir, out } => {
            let text = std::fs::read_to_string(&spec)?;
            let ospec: ioptim::OptimSpec = serde_json::from_str(&text)?;
            let store = idata::DataStore::open(std::path::Path::new(&data_dir), &ospec.base.symbol)?;
            let mut aux = iengine::AuxStores::open(std::path::Path::new(&data_dir), &ospec.base);
            // Cross-index Midcap spot adjustment (own pct/direction) on each combo.
            if let Some(m) = &ospec.midcap {
                aux = aux.with_midcap_spot_adjust(std::path::Path::new(&data_dir), &m.symbol, m.spot_adjust);
            }
            let n_combos = ioptim::expand(&ospec).len();
            println!("optimizing {} combos for {}…", n_combos, ospec.base.symbol);
            // Open the Midcap overlay store if the spec configures one.
            let midcap_store = ospec.midcap.as_ref().and_then(|m| {
                idata::DataStore::open(std::path::Path::new(&data_dir), &m.symbol).ok()
            });
            let results = match &out {
                Some(zip) => ioptim::run_to_zip(&store, &ospec, std::path::Path::new(zip), &aux, midcap_store.as_ref())?,
                None => ioptim::run(&store, &ospec, &aux),
            };
            println!("ranked {} combos (top 15):", results.len());
            println!("  {:<24} {:>7} {:>10} {:>8} {:>8} {:>8}", "combo", "trades", "pnl%", "maxDD%", "CAGR%", "CAR/MDD");
            for r in results.iter().take(15) {
                let s = &r.summary;
                println!(
                    "  {:<24} {:>7} {:>+9.2}% {:>+7.2}% {:>+7.2}% {:>8.2}",
                    r.label, s.num_trades, s.total_pnl_pct, s.max_dd_pct, s.cagr, s.car_mdd
                );
            }
            if let Some(zip) = out {
                println!("wrote ZIP: {zip}");
            }
            Ok(())
        }
    }
}
