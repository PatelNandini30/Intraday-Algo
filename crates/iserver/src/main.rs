//! `iserver` — axum HTTP API for the intraday backtester.
//!
//! Own port (default 8200) so it never collides with the EOD app. In-process
//! job queue + MB memory-gate + RSS watchdog + SQLite job store land in PLAN
//! phase 7. mimalloc is the global allocator (OOM-safety Layer 5).

use mimalloc::MiMalloc;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

use axum::{routing::get, Json, Router};
use serde::Serialize;

/// Default API port. EOD uses 8000; we deliberately use 8200.
const DEFAULT_PORT: u16 = 8200;

#[derive(Serialize)]
struct Health {
    status: &'static str,
    service: &'static str,
    version: &'static str,
}

async fn health() -> Json<Health> {
    Json(Health {
        status: "ok",
        service: "intraday-algo",
        version: env!("CARGO_PKG_VERSION"),
    })
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let port: u16 = std::env::var("INTRADAY_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_PORT);

    let app = Router::new()
        .route("/health", get(health))
        .route("/health/mem", get(health));

    let addr = format!("0.0.0.0:{port}");
    tracing::info!("intraday-algo listening on {addr}");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
