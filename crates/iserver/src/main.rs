//! `iserver` — axum HTTP API for the intraday backtester.
//!
//! Own port (default 8200) so it never collides with the EOD app. An in-process
//! MB **memory-gate** (tokio semaphore) bounds concurrent heavy work (OOM-safety
//! Layer 3); `/health/mem` reports RSS (Layer 5). Optimize runs as a background
//! job; backtest runs synchronously on a blocking thread under the gate.
//! mimalloc is the global allocator (Layer 5).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use mimalloc::MiMalloc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{Mutex, Semaphore};

use idata::DataStore;
use iengine::{analyze, run_backtest_aux, AuxStores, Strategy};
use ioptim::OptimSpec;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

const DEFAULT_PORT: u16 = 8200;

#[derive(Clone)]
struct AppState {
    data_dir: PathBuf,
    gate: Arc<Semaphore>,
    gate_budget: u32,
    jobs: Arc<Mutex<HashMap<String, Job>>>,
    next_id: Arc<AtomicU64>,
}

#[derive(Clone, Serialize)]
struct Job {
    id: String,
    status: String, // queued | running | done | failed
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Deserialize)]
struct MidcapReq {
    symbol: String,
    /// "spot" | "hypothetical"
    mode: String,
    /// "Sell" | "Buy"
    position: String,
    #[serde(default)]
    cost: f64,
}

#[derive(Deserialize)]
struct BacktestReq {
    strategy: Strategy,
    from: chrono::NaiveDate,
    to: chrono::NaiveDate,
    #[serde(default)]
    midcap: Option<MidcapReq>,
}

fn rss_mb() -> f64 {
    // /proc/self/statm: size resident shared ... (in pages)
    if let Ok(s) = std::fs::read_to_string("/proc/self/statm") {
        if let Some(res) = s.split_whitespace().nth(1) {
            if let Ok(pages) = res.parse::<u64>() {
                let page = 4096u64; // typical
                return (pages * page) as f64 / (1024.0 * 1024.0);
            }
        }
    }
    0.0
}

async fn health() -> Json<Value> {
    Json(json!({"status":"ok","service":"intraday-algo","version":env!("CARGO_PKG_VERSION")}))
}

async fn health_mem(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "rss_mb": rss_mb(),
        "gate_budget_mb": st.gate_budget,
        "gate_available_mb": st.gate.available_permits(),
    }))
}

async fn run_backtest_ep(
    State(st): State<AppState>,
    Json(req): Json<BacktestReq>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let cost = 1500u32.min(st.gate_budget);
    let _permit = st
        .gate
        .clone()
        .acquire_many_owned(cost)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let data_dir = st.data_dir.clone();
    let out = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let store = DataStore::open(&data_dir, &req.strategy.symbol)?;
        let aux = AuxStores::open(&data_dir, &req.strategy);
        let res = run_backtest_aux(&store, &req.strategy, req.from, req.to, &aux)?;
        let a = analyze(&res.rows);
        let mut json = analysis_json(&a, res.skipped);
        // Optional NIFTY+Midcap overlay.
        if let Some(mc) = &req.midcap {
            use iengine::{MidcapConfig, MidcapLeg, MidcapMode};
            let mode = if mc.mode.eq_ignore_ascii_case("hypothetical") {
                MidcapMode::Hypothetical
            } else {
                MidcapMode::Spot
            };
            let pos = if mc.position.eq_ignore_ascii_case("buy") {
                idata::PosSide::Buy
            } else {
                idata::PosSide::Sell
            };
            if let Ok(mstore) = DataStore::open(&data_dir, &mc.symbol) {
                let cfg = MidcapConfig {
                    symbol: mc.symbol.clone(),
                    legs: vec![MidcapLeg { mode, position: pos, cost_pct_per_month: mc.cost }],
                };
                let ov = iengine::compute_overlay(&a, &res.rows, &mstore, &cfg);
                json["overlay"] = serde_json::json!({
                    "combined_total_pct": ov.summary.combined_total_pct,
                    "combined_max_dd_pct": ov.summary.combined_max_dd_pct,
                    "combined_live_dd_max": ov.summary.combined_live_dd_max,
                    "trades": ov.trades.iter().map(|c| serde_json::json!({
                        "entry": c.entry_date.to_string(),
                        "nifty_pnl_pct": c.nifty_pnl_pct,
                        "midcap_leg_pnl_pct": c.midcap_leg_pnl_pct,
                        "combined_net_pct": c.combined_net_pct,
                        "combined_cumulative": c.combined_cumulative,
                        "combined_live_dd": c.combined_live_dd,
                    })).collect::<Vec<_>>(),
                });
            }
        }
        Ok(json)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    Ok(Json(out))
}

fn analysis_json(a: &iengine::Analysis, skipped: u32) -> Value {
    let s = &a.summary;
    let trades: Vec<Value> = a
        .trades
        .iter()
        .map(|t| {
            json!({
                "trade_id": t.trade_id,
                "entry": t.entry_date.to_string(),
                "exit": t.exit_date.to_string(),
                "pnl_pct": t.pnl_pct,
                "net_pnl_rupees": t.net_pnl_rupees,
                "cumulative": t.cumulative,
                "peak": t.peak,
                "dd_pct": t.dd_pct,
                "final_mae": t.final_mae,
                "live_dd": t.live_dd,
            })
        })
        .collect();
    json!({
        "summary": {
            "trades": s.num_trades,
            "total_pnl_rupees": s.total_pnl_rupees,
            "total_pnl_pct": s.total_pnl_pct,
            "win_pct": s.win_pct,
            "max_dd_pct": s.max_dd_pct,
            "cagr": s.cagr,
            "car_mdd": s.car_mdd,
            "live_dd_max": s.live_dd_max,
        },
        "skipped": skipped,
        "trades": trades,
    })
}

#[derive(Deserialize)]
struct OptimizeReq {
    spec: OptimSpec,
}

async fn optimize_ep(
    State(st): State<AppState>,
    Json(req): Json<OptimizeReq>,
) -> Json<Value> {
    let id = format!("job-{}", st.next_id.fetch_add(1, Ordering::Relaxed));
    {
        let mut jobs = st.jobs.lock().await;
        jobs.insert(id.clone(), Job { id: id.clone(), status: "queued".into(), result: None, error: None });
    }

    let st2 = st.clone();
    let id2 = id.clone();
    tokio::spawn(async move {
        let cost = 3000u32.min(st2.gate_budget);
        let permit = st2.gate.clone().acquire_many_owned(cost).await;
        set_status(&st2, &id2, "running").await;
        let data_dir = st2.data_dir.clone();
        let spec = req.spec;
        let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
            let store = DataStore::open(&data_dir, &spec.base.symbol)?;
            let aux = AuxStores::open(&data_dir, &spec.base);
            let results = ioptim::run(&store, &spec, &aux);
            let rows: Vec<Value> = results
                .iter()
                .map(|r| {
                    json!({
                        "combo": r.label,
                        "trades": r.summary.num_trades,
                        "total_pnl_pct": r.summary.total_pnl_pct,
                        "max_dd_pct": r.summary.max_dd_pct,
                        "cagr": r.summary.cagr,
                        "car_mdd": r.summary.car_mdd,
                    })
                })
                .collect();
            Ok(json!({ "combos": rows }))
        })
        .await;
        drop(permit);

        let mut jobs = st2.jobs.lock().await;
        if let Some(j) = jobs.get_mut(&id2) {
            match res {
                Ok(Ok(v)) => {
                    j.status = "done".into();
                    j.result = Some(v);
                }
                Ok(Err(e)) => {
                    j.status = "failed".into();
                    j.error = Some(e.to_string());
                }
                Err(e) => {
                    j.status = "failed".into();
                    j.error = Some(e.to_string());
                }
            }
        }
    });

    Json(json!({ "job_id": id, "status": "queued" }))
}

async fn set_status(st: &AppState, id: &str, status: &str) {
    let mut jobs = st.jobs.lock().await;
    if let Some(j) = jobs.get_mut(id) {
        j.status = status.into();
    }
}

async fn job_ep(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Job>, StatusCode> {
    let jobs = st.jobs.lock().await;
    jobs.get(&id).cloned().map(Json).ok_or(StatusCode::NOT_FOUND)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let port: u16 = std::env::var("INTRADAY_PORT").ok().and_then(|s| s.parse().ok()).unwrap_or(DEFAULT_PORT);
    let data_dir =
        PathBuf::from(std::env::var("INTRADAY_DATA_DIR").unwrap_or_else(|_| "/data/intraday".into()));
    // coexist profile default ~3 GB; intraday-alone can raise via env.
    let gate_budget: u32 =
        std::env::var("INTRADAY_GATE_MB").ok().and_then(|s| s.parse().ok()).unwrap_or(3000);

    let state = AppState {
        data_dir,
        gate: Arc::new(Semaphore::new(gate_budget as usize)),
        gate_budget,
        jobs: Arc::new(Mutex::new(HashMap::new())),
        next_id: Arc::new(AtomicU64::new(1)),
    };

    let mut app = Router::new()
        .route("/health", get(health))
        .route("/health/mem", get(health_mem))
        .route("/backtest", post(run_backtest_ep))
        .route("/optimize", post(optimize_ep))
        .route("/jobs/:id", get(job_ep))
        .with_state(state);

    // Serve the built React UI (if present) so one process = UI + API. API
    // routes above take precedence; everything else falls back to the SPA.
    let ui_dir = std::env::var("INTRADAY_UI_DIR").unwrap_or_else(|_| "frontend/dist".into());
    if std::path::Path::new(&ui_dir).is_dir() {
        let index = format!("{ui_dir}/index.html");
        app = app.fallback_service(
            tower_http::services::ServeDir::new(&ui_dir)
                .fallback(tower_http::services::ServeFile::new(index)),
        );
        tracing::info!("serving UI from {ui_dir}");
    } else {
        tracing::info!("no UI dir at {ui_dir} (API-only)");
    }

    let addr = format!("0.0.0.0:{port}");
    tracing::info!("intraday-algo API on {addr} (gate {gate_budget} MB)");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
