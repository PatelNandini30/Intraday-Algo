//! `iengine` — pure, deterministic intraday backtest engine.
//!
//! Mirrors the EOD engine's formulas on 1-minute bars: strike selection, DTE +
//! time-of-day scheduling, per-leg & overall SL/Target/Trail, SL-with-buffer,
//! re-entry, MAE/MFE, analytics (Live-DD prev-peak rule), NIFTY+Midcap overlay.
//! Takes a data view + strategy spec and returns tradesheet rows + analytics;
//! does no I/O so it parallelises trivially in the optimizer.
//!
//! Build-out order tracked in PLAN phases 2–4.

pub mod strategy;

/// Crate version marker (placeholder until the engine lands in Phase 2).
pub const ENGINE_ABI: u32 = 1;
