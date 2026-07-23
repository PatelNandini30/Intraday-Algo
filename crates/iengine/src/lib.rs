//! `iengine` — pure, deterministic intraday backtest engine.
//!
//! Mirrors the EOD engine's formulas on 1-minute bars: strike selection, DTE +
//! time-of-day scheduling, per-leg & overall SL/Target/Trail, SL-with-buffer,
//! re-entry, MAE/MFE, analytics (Live-DD prev-peak rule), NIFTY+Midcap overlay.
//! Takes a data view + strategy spec and returns tradesheet rows + analytics;
//! does no I/O so it parallelises trivially in the optimizer.
//!
//! Build-out order tracked in PLAN phases 2–4.

pub mod analytics;
pub mod bs;
pub mod engine;
pub mod overlay;
pub mod strategy;

pub use analytics::{analyze, patches, Analysis, Patch, PatchTrade, Summary, TradeAnalytics};
pub use overlay::{compute_overlay, CombinedTrade, MidcapConfig, MidcapLeg, MidcapMode, Overlay};
pub use engine::{
    run_backtest, run_backtest_aux, run_intraday, AuxStores, BacktestResult, ExitReason, SkipInfo,
    TradeLegRow,
};
pub use strategy::{
    EntryFilter, ExpiryType, Leg, OverallBasis, OverallLevel, OverallStop, ReEntry, Segment,
    SlBuffer, SpotAdjust, SpotDir, StopBasis, StopLevel, StopSpec, Strategy, StrikeBuffer,
    StrikeMode, TimingSpec, TradeType, TrailSpec, WaitTrade,
};

/// Engine ABI marker.
pub const ENGINE_ABI: u32 = 1;
