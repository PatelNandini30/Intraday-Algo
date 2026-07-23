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

use arrow::array::{ArrayRef, Float64Array, Int64Array, StringArray};
use arrow::datatypes::{DataType, Field, Schema};
use arrow::ipc::writer::StreamWriter;
use arrow::record_batch::RecordBatch;
use iengine::{run_intraday, ExpiryType, Leg, Segment, StopBasis, StopLevel, StopSpec, StrikeMode, TimingSpec};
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
    /// Independent spot adjustment evaluated on the Midcap index (null = none).
    #[serde(default)]
    spot_adjust: Option<iengine::SpotAdjust>,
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
        let mut aux = AuxStores::open(&data_dir, &req.strategy);
        // Cross-index Midcap spot adjustment (own pct/direction): drives the MAIN
        // trade (earliest NIFTY-vs-Midcap breach wins), mirroring EOD.
        if let Some(mc) = &req.midcap {
            aux = aux.with_midcap_spot_adjust(&data_dir, &mc.symbol, mc.spot_adjust);
        }
        let res = run_backtest_aux(&store, &req.strategy, req.from, req.to, &aux)?;
        let a = analyze(&res.rows);
        let mut json = analysis_json(&a, &res.rows, res.skipped, &res.skips);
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
                    spot_adjust: mc.spot_adjust,
                };
                let ov = iengine::compute_overlay(&a, &res.rows, &mstore, &cfg);
                json["overlay"] = serde_json::json!({
                    "combined_total_pct": ov.summary.combined_total_pct,
                    "combined_max_dd_pct": ov.summary.combined_max_dd_pct,
                    "combined_live_dd_max": ov.summary.combined_live_dd_max,
                    "trades": ov.trades.iter().map(|c| serde_json::json!({
                        "trade_id": c.trade_id,
                        "segment": c.segment,
                        "entry": c.entry_date.to_string(),
                        "exit": c.exit_date.to_string(),
                        "nifty_pnl_pct": c.nifty_pnl_pct,
                        "midcap_entry_spot": c.midcap_entry_spot,
                        "midcap_exit_spot": c.midcap_exit_spot,
                        "midcap_no_of_days": c.midcap_no_of_days,
                        "midcap_leg_pnl_pct": c.midcap_leg_pnl_pct,
                        "midcap_rollover_pct": c.midcap_rollover_pct,
                        "midcap_mae": c.midcap_mae,
                        "midcap_mfe": c.midcap_mfe,
                        "combined_net_pct": c.combined_net_pct,
                        "combined_final_mae": c.combined_final_mae,
                        "combined_cumulative": c.combined_cumulative,
                        "combined_peak": c.combined_peak,
                        "combined_dd_pct": c.combined_dd_pct,
                        "combined_lowest_nav": c.combined_lowest_nav,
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

async fn export_xlsx_ep(
    State(st): State<AppState>,
    Json(req): Json<BacktestReq>,
) -> Result<axum::response::Response, (StatusCode, String)> {
    let cost = 1500u32.min(st.gate_budget);
    let _permit = st.gate.clone().acquire_many_owned(cost).await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let data_dir = st.data_dir.clone();
    let bytes = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<u8>> {
        let store = DataStore::open(&data_dir, &req.strategy.symbol)?;
        let mut aux = AuxStores::open(&data_dir, &req.strategy);
        // Cross-index Midcap spot adjustment (own pct/direction): drives the MAIN
        // trade (earliest NIFTY-vs-Midcap breach wins), mirroring EOD.
        if let Some(mc) = &req.midcap {
            aux = aux.with_midcap_spot_adjust(&data_dir, &mc.symbol, mc.spot_adjust);
        }
        let res = run_backtest_aux(&store, &req.strategy, req.from, req.to, &aux)?;
        let a = analyze(&res.rows);
        // Include the Combined (Midcap) sheet when both NIFTY + Midcap are selected.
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
                    spot_adjust: mc.spot_adjust,
                };
                let ov = iengine::compute_overlay(&a, &res.rows, &mstore, &cfg);
                let segs = req.strategy.filter.as_ref().map(|f| f.segments.clone()).unwrap_or_default();
                return ireport::workbook_bytes_overlay(&req.strategy.symbol, &res.rows, &a, &ov, &segs, &res.skips);
            }
        }
        ireport::workbook_bytes(&req.strategy.symbol, &res.rows, &a, &res.skips)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    let mut resp = axum::response::Response::new(axum::body::Body::from(bytes));
    let h = resp.headers_mut();
    h.insert("content-type", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".parse().unwrap());
    h.insert("content-disposition", "attachment; filename=\"intraday-backtest.xlsx\"".parse().unwrap());
    Ok(resp)
}

fn reason_label(r: iengine::ExitReason) -> &'static str {
    use iengine::ExitReason::*;
    match r {
        Time => "TIME",
        StopLoss => "SL",
        Target => "TARGET",
        TrailingStop => "TRAIL SL",
        OverallSl => "OVERALL SL",
        OverallTarget => "OVERALL TGT",
        SpotAdjust => "SPOT ADJ",
        MidcapSpotAdjust => "MIDCAP SPOT ADJ",
        CompleteStopLoss => "COMPLETE SL",
        CompleteTarget => "COMPLETE TGT",
        FilterEnd => "FILTER END",
        RangeEnd => "RANGE END",
        Rollover => "ROLLOVER",
    }
}

fn analysis_json(
    a: &iengine::Analysis,
    rows: &[iengine::TradeLegRow],
    skipped: u32,
    skips: &[iengine::SkipInfo],
) -> Value {
    let s = &a.summary;
    // Per-segment leg detail (strike / type / B-S / prices), keyed by NAV node
    // = (trade_id, spot-adjust segment) so each segment maps to its own analytics.
    use std::collections::HashMap;
    let mut legs_by_node: HashMap<(u32, u32), Vec<Value>> = HashMap::new();
    for row in rows {
        legs_by_node.entry((row.trade_id, row.segment)).or_default().push(json!({
            "leg_id": row.leg_id,
            "roll_count": row.roll_count,
            "expiry": row.expiry.to_string(),
            "type": match row.opt { idata::OptType::Ce => "CE", idata::OptType::Pe => "PE" },
            "strike": row.strike_x100 as f64 / 100.0,
            "side": match row.side { idata::PosSide::Buy => "BUY", idata::PosSide::Sell => "SELL" },
            "qty": row.qty,
            "entry_price": row.entry_x100 as f64 / 100.0,
            "exit_price": row.exit_x100 as f64 / 100.0,
            "entry_spot": row.entry_spot_x100 as f64 / 100.0,
            "exit_spot": row.exit_spot_x100 as f64 / 100.0,
            "mae": row.mae_pct,
            "mfe": row.mfe_pct,
            "reason": reason_label(row.exit_reason),
            "strike_shift": row.strike_shift,
        }));
    }

    let trades: Vec<Value> = a
        .trades
        .iter()
        .map(|t| {
            json!({
                "trade_id": t.trade_id,
                "segment": t.segment,
                "entry": t.entry_date.to_string(),
                "exit": t.exit_date.to_string(),
                "entry_time": hhmm(t.entry_minute),
                "exit_time": hhmm(t.exit_minute),
                "pnl_pct": t.pnl_pct,
                "net_pnl": t.net_pnl,
                "ce_pnl": t.ce_pnl,
                "pe_pnl": t.pe_pnl,
                "spot_pnl": t.spot_pnl,
                "cumulative": t.cumulative,
                "peak": t.peak,
                "dd_pct": t.dd_pct,
                "final_mae": t.final_mae,
                "net_mae1": t.net_mae1,
                "net_mae2": t.net_mae2,
                "live_dd": t.live_dd,
                "legs": legs_by_node.remove(&(t.trade_id, t.segment)).unwrap_or_default(),
            })
        })
        .collect();
    json!({
        "summary": {
            "trades": s.num_trades,
            "total_pnl": s.total_pnl,
            "total_pnl_pct": s.total_pnl_pct,
            "win_pct": s.win_pct,
            "loss_pct": s.loss_pct,
            "avg_win_pct": s.avg_win_pct,
            "avg_loss_pct": s.avg_loss_pct,
            "max_dd_pct": s.max_dd_pct,
            "cagr": s.cagr,
            "car_mdd": s.car_mdd,
            "live_dd_max": s.live_dd_max,
            "live_dd_avg": s.live_dd_avg,
            "expectancy": s.expectancy,
            "profit_factor": s.profit_factor,
            "reward_to_risk": s.reward_to_risk,
            "max_win_pct": s.max_win_pct,
            "max_loss_pct": s.max_loss_pct,
            "max_win_streak": s.max_win_streak,
            "max_loss_streak": s.max_loss_streak,
            "outlier_live_dd": s.outlier_live_dd,
            "positive_outlier": s.positive_outlier,
            "negative_outlier": s.negative_outlier,
        },
        "skipped": skipped,
        "skips": skips.iter().map(|k| json!({
            "trade_id": k.trade_id,
            "entry_date": k.entry_date.to_string(),
            "reason": k.reason,
        })).collect::<Vec<_>>(),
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
            let mut aux = AuxStores::open(&data_dir, &spec.base);
            // Cross-index Midcap spot adjustment (own pct/direction) on each combo.
            if let Some(mc) = &spec.midcap {
                aux = aux.with_midcap_spot_adjust(&data_dir, &mc.symbol, mc.spot_adjust);
            }
            let results = ioptim::run(&store, &spec, &aux);
            let rows: Vec<Value> = results
                .iter()
                .map(|r| {
                    let s = &r.summary;
                    let car_mdd_live =
                        if s.live_dd_max != 0.0 { s.cagr / s.live_dd_max.abs() } else { 0.0 };
                    let recovery =
                        if s.max_dd_pct != 0.0 { s.total_pnl_pct / s.max_dd_pct.abs() } else { 0.0 };
                    json!({
                        "combo": r.label,
                        "trades": s.num_trades,
                        "total_pnl_pct": s.total_pnl_pct,
                        "win_pct": s.win_pct,
                        "max_dd_pct": s.max_dd_pct,
                        "cagr": s.cagr,
                        "car_mdd": s.car_mdd,
                        "car_mdd_live": car_mdd_live,
                        "live_dd_max": s.live_dd_max,
                        "recovery_factor": recovery,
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

/// Run the sweep and stream a ZIP of the master summary + per-combo XLSX
/// (each with a Combined (Midcap) sheet when the spec configures the overlay).
async fn optimize_zip_ep(
    State(st): State<AppState>,
    Json(req): Json<OptimizeReq>,
) -> Result<axum::response::Response, (StatusCode, String)> {
    let cost = 3000u32.min(st.gate_budget);
    let _permit = st.gate.clone().acquire_many_owned(cost).await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let data_dir = st.data_dir.clone();
    let uniq = st.next_id.fetch_add(1, Ordering::Relaxed);
    let bytes = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<u8>> {
        let spec = req.spec;
        let store = DataStore::open(&data_dir, &spec.base.symbol)?;
        let mut aux = AuxStores::open(&data_dir, &spec.base);
        // Cross-index Midcap spot adjustment (own pct/direction) on each combo.
        if let Some(mc) = &spec.midcap {
            aux = aux.with_midcap_spot_adjust(&data_dir, &mc.symbol, mc.spot_adjust);
        }
        let midcap_store = spec.midcap.as_ref().and_then(|m| DataStore::open(&data_dir, &m.symbol).ok());
        let tmp = std::env::temp_dir().join(format!("optim-{}-{}.zip", std::process::id(), uniq));
        ioptim::run_to_zip(&store, &spec, &tmp, &aux, midcap_store.as_ref())?;
        let bytes = std::fs::read(&tmp)?;
        let _ = std::fs::remove_file(&tmp);
        Ok(bytes)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    let mut resp = axum::response::Response::new(axum::body::Body::from(bytes));
    let h = resp.headers_mut();
    h.insert("content-type", "application/zip".parse().unwrap());
    h.insert("content-disposition", "attachment; filename=\"intraday-optimizer.zip\"".parse().unwrap());
    Ok(resp)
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

// ---- ShellQuant intraday contract adapter ---------------------------------
#[derive(Deserialize)]
struct IStrike {
    #[allow(dead_code)]
    mode: String,
    #[serde(default)]
    value: i64,
}
#[derive(Deserialize)]
struct ILevel {
    #[serde(rename = "type")]
    kind: String,
    value: f64,
}
#[derive(Deserialize)]
struct ILeg {
    opt_type: String,
    action: String,
    strike_selection: IStrike,
    expiry: String,
    #[serde(default = "one")]
    quantity: u32,
    #[serde(default)]
    sl: Option<ILevel>,
    #[serde(default)]
    target: Option<ILevel>,
}
fn one() -> u32 {
    1
}
#[derive(Deserialize)]
struct IntradayReq {
    symbol: String,
    date_from: chrono::NaiveDate,
    date_to: chrono::NaiveDate,
    entry_time: String,
    square_off_time: String,
    legs: Vec<ILeg>,
}

fn lot_size_for(symbol: &str) -> i64 {
    match symbol {
        "BANKNIFTY" => 35,
        "FINNIFTY" => 65,
        "MIDCPNIFTY" => 120,
        _ => 75, // NIFTY
    }
}

fn strike_mode(opt: idata::OptType, value: i64) -> StrikeMode {
    use idata::OptType::*;
    if value == 0 {
        return StrikeMode::Atm;
    }
    match opt {
        Ce => if value > 0 { StrikeMode::Otm(value as u32) } else { StrikeMode::Itm((-value) as u32) },
        Pe => if value > 0 { StrikeMode::Itm(value as u32) } else { StrikeMode::Otm((-value) as u32) },
    }
}

fn level(l: &ILevel) -> StopLevel {
    StopLevel {
        basis: if l.kind.eq_ignore_ascii_case("points") { StopBasis::Points } else { StopBasis::Pct },
        value: l.value,
    }
}

fn build_intraday_strategy(req: &IntradayReq) -> anyhow::Result<Strategy> {
    let emin = idata::types::clock_to_min(&req.entry_time).ok_or_else(|| anyhow::anyhow!("bad entry_time"))?;
    let xmin = idata::types::clock_to_min(&req.square_off_time).ok_or_else(|| anyhow::anyhow!("bad square_off_time"))?;
    let legs = req
        .legs
        .iter()
        .map(|l| -> anyhow::Result<Leg> {
            let opt = idata::OptType::parse(&l.opt_type).ok_or_else(|| anyhow::anyhow!("bad opt_type"))?;
            let side = idata::PosSide::parse(&l.action).ok_or_else(|| anyhow::anyhow!("bad action"))?;
            let expiry = match l.expiry.to_uppercase().as_str() {
                "WEEKLY" => ExpiryType::Weekly,
                "NEXT_WEEKLY" => ExpiryType::NextWeekly,
                "MONTHLY" => ExpiryType::Monthly,
                "NEXT_MONTHLY" => ExpiryType::NextMonthly,
                _ => ExpiryType::Weekly,
            };
            Ok(Leg {
                segment: Segment::Options,
                opt_type: opt,
                side,
                lots: l.quantity.max(1),
                expiry,
                strike: strike_mode(opt, l.strike_selection.value),
                entry: TimingSpec { days_before_expiry: 0, minute_of_day: emin },
                exit: TimingSpec { days_before_expiry: 0, minute_of_day: xmin },
                stop: StopSpec { sl: l.sl.as_ref().map(level), target: l.target.as_ref().map(level), trail: None, sl_buffer: None, breakeven: None },
                re_entry: None,
                ul_hypothetical: false,
                ul_cost: 0.0,
                strike_gap: 0.0,
                strike_buffer: None,
                wait_trade: None,
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(Strategy {
        symbol: req.symbol.clone(),
        lot_size: lot_size_for(&req.symbol),
        slippage_pct: 0.0,
        overall: None,
        filter: None,
        spot_adjust: None,
        rollover_min_days: None,
        rollover_reentry: false,
        square_off: Default::default(),
        rollover_strike_mode: Default::default(),
        // This legacy adapter forces same-day entry/exit (days_before_expiry=0);
        // it predates the trade_type selector, so keep it Positional/defaults.
        trade_type: Default::default(),
        btst_restart_min: None,
        risk_free_rate: None,
        dividend_yield: None,
        sync_weekly_roll: false,
        monthly_expiry_shift: true,
        legs,
    })
}

fn hhmm(min: u16) -> String {
    format!("{:02}:{:02}", min / 60, min % 60)
}

/// Encode the tradesheet as Arrow IPC stream bytes (the schema the ShellQuant
/// `arrowDecoder` expects).
fn encode_tradesheet(rows: &[iengine::TradeLegRow], symbol: &str) -> anyhow::Result<Vec<u8>> {
    let sv = |f: &dyn Fn(&iengine::TradeLegRow) -> String| -> ArrayRef {
        Arc::new(StringArray::from(rows.iter().map(f).collect::<Vec<_>>()))
    };
    let fv = |f: &dyn Fn(&iengine::TradeLegRow) -> f64| -> ArrayRef {
        Arc::new(Float64Array::from(rows.iter().map(f).collect::<Vec<_>>()))
    };

    let schema = Schema::new(vec![
        Field::new("date", DataType::Utf8, false),
        Field::new("symbol", DataType::Utf8, false),
        Field::new("expiry", DataType::Utf8, false),
        Field::new("strike", DataType::Float64, false),
        Field::new("opt_type", DataType::Utf8, false),
        Field::new("action", DataType::Utf8, false),
        Field::new("entry_time", DataType::Utf8, false),
        Field::new("entry_price", DataType::Float64, false),
        Field::new("exit_time", DataType::Utf8, false),
        Field::new("exit_price", DataType::Float64, false),
        Field::new("exit_reason", DataType::Utf8, false),
        Field::new("quantity", DataType::Int64, false),
        Field::new("pnl", DataType::Float64, false),
        Field::new("mae", DataType::Float64, false),
        Field::new("mfe", DataType::Float64, false),
    ]);
    let sym = symbol.to_string();
    let cols: Vec<ArrayRef> = vec![
        sv(&|r| r.entry_date.to_string()),
        Arc::new(StringArray::from(vec![sym.clone(); rows.len()])),
        sv(&|r| r.expiry.to_string()),
        fv(&|r| r.strike_x100 as f64 / 100.0),
        sv(&|r| match r.opt { idata::OptType::Ce => "CE".into(), idata::OptType::Pe => "PE".into() }),
        sv(&|r| match r.side { idata::PosSide::Buy => "BUY".into(), idata::PosSide::Sell => "SELL".into() }),
        sv(&|r| hhmm(r.entry_minute)),
        fv(&|r| r.entry_x100 as f64 / 100.0),
        sv(&|r| hhmm(r.exit_minute)),
        fv(&|r| r.exit_x100 as f64 / 100.0),
        sv(&|r| format!("{:?}", r.exit_reason)),
        Arc::new(Int64Array::from(rows.iter().map(|r| r.qty).collect::<Vec<_>>())),
        fv(&|r| (r.net_pnl_x100 as f64 / 100.0) * r.qty as f64),
        fv(&|r| r.mae_pct),
        fv(&|r| r.mfe_pct),
    ];
    let batch = RecordBatch::try_new(Arc::new(schema), cols)?;
    let mut buf = Vec::new();
    {
        let mut w = StreamWriter::try_new(&mut buf, &batch.schema())?;
        w.write(&batch)?;
        w.finish()?;
    }
    Ok(buf)
}

async fn intraday_backtest_ep(
    State(st): State<AppState>,
    Json(req): Json<IntradayReq>,
) -> Result<axum::response::Response, (StatusCode, String)> {
    let cost = 1500u32.min(st.gate_budget);
    let _permit = st.gate.clone().acquire_many_owned(cost).await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let data_dir = st.data_dir.clone();
    let bytes = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<u8>> {
        let strat = build_intraday_strategy(&req)?;
        let store = DataStore::open(&data_dir, &strat.symbol)?;
        let res = run_intraday(&store, &strat, req.date_from, req.date_to)?;
        encode_tradesheet(&res.rows, &strat.symbol)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    let mut resp = axum::response::Response::new(axum::body::Body::from(bytes));
    resp.headers_mut().insert("content-type", "application/octet-stream".parse().unwrap());
    Ok(resp)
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
        .route("/backtest/xlsx", post(export_xlsx_ep))
        .route("/optimize", post(optimize_ep))
        .route("/optimize/zip", post(optimize_zip_ep))
        .route("/jobs/:id", get(job_ep))
        // ShellQuant intraday contract (Arrow IPC tradesheet, synchronous).
        .route("/api/intraday/backtest", post(intraday_backtest_ep))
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
