//! `ioptim` — parameter-sweep optimizer over `iengine`.
//!
//! Param expansion + combo labeling, rayon parallel sweep sharing one read-only
//! mmap data map, metrics aggregation, and the 3 outputs (per-combo XLSX,
//! master summary, ZIP). Memory-gated so concurrent combos stay within budget
//! (OOM-safety Layer 3). Build-out in PLAN phase 6.

/// Default optimizer combo cap (mirrors EOD `OPTIMIZE_MAX_COMBOS`).
pub const DEFAULT_MAX_COMBOS: usize = 100_000;
