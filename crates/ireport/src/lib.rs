//! `ireport` — Excel/ZIP output via `rust_xlsxwriter`, streaming to disk
//! (constant memory, OOM-safety Layer 2).
//!
//! Reproduces the EOD workbook: dynamic tradesheet columns, 3-block summary,
//! the patch-wise 4th tab, and the optimizer's per-combo XLSX + master summary
//! + ZIP. Build-out in PLAN phase 5.

/// Placeholder marker until the workbook writer lands.
pub const REPORT_FORMAT_VERSION: u32 = 1;
