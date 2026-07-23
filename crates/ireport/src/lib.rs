//! `ireport` — Excel/ZIP output via `rust_xlsxwriter`, written to disk or a
//! buffer (constant memory; OOM-safety Layer 2).
//!
//! Reproduces the look of the separate `Algo_Test_Software` 3-sheet combo
//! export (navy palette, Calibri, green/red P&L): a **Trade Sheet** (with
//! Midcap + Combined columns merged inline when an overlay ran), a **Summary**
//! sheet, and — for the Midcap overlay only — a **Patch wise** sheet. Values
//! stay in this engine's POINTS convention. All layout lives in `algotest`.

use anyhow::Result;
use rust_xlsxwriter::Workbook;

use iengine::{Analysis, ExitReason, Overlay, SkipInfo, TradeLegRow};

mod algotest;

pub(crate) fn reason_str(r: ExitReason) -> &'static str {
    match r {
        ExitReason::Time => "TIME",
        ExitReason::StopLoss => "SL",
        ExitReason::Target => "TARGET",
        ExitReason::TrailingStop => "TRAIL SL",
        ExitReason::OverallSl => "OVERALL SL",
        ExitReason::OverallTarget => "OVERALL TGT",
        ExitReason::SpotAdjust => "SPOT ADJ",
        ExitReason::MidcapSpotAdjust => "MIDCAP SPOT ADJ",
        ExitReason::CompleteStopLoss => "COMPLETE SL",
        ExitReason::CompleteTarget => "COMPLETE TGT",
        ExitReason::FilterEnd => "FILTER END",
        ExitReason::RangeEnd => "RANGE END",
        ExitReason::Rollover => "ROLLOVER",
    }
}

/// NIFTY-only workbook (Trade Sheet + Summary) as in-memory .xlsx bytes.
pub fn workbook_bytes(
    symbol: &str,
    rows: &[TradeLegRow],
    analysis: &Analysis,
    skips: &[SkipInfo],
) -> Result<Vec<u8>> {
    let mut wb = Workbook::new();
    algotest::write_nifty_workbook(&mut wb, symbol, rows, analysis, skips)?;
    Ok(wb.save_to_buffer()?)
}

/// NIFTY + Midcap overlay workbook (Trade Sheet + Summary + Patch wise) as bytes.
pub fn workbook_bytes_overlay(
    symbol: &str,
    rows: &[TradeLegRow],
    analysis: &Analysis,
    overlay: &Overlay,
    segments: &[(chrono::NaiveDate, chrono::NaiveDate)],
    skips: &[SkipInfo],
) -> Result<Vec<u8>> {
    let mut wb = Workbook::new();
    algotest::write_overlay_workbook(&mut wb, symbol, rows, analysis, overlay, segments, skips)?;
    Ok(wb.save_to_buffer()?)
}

/// Write the NIFTY-only workbook directly to a path (streamed by the library).
pub fn write_workbook(
    path: &std::path::Path,
    symbol: &str,
    rows: &[TradeLegRow],
    analysis: &Analysis,
    skips: &[SkipInfo],
) -> Result<()> {
    let mut wb = Workbook::new();
    algotest::write_nifty_workbook(&mut wb, symbol, rows, analysis, skips)?;
    wb.save(path)?;
    Ok(())
}

/// Write the NIFTY + Midcap overlay workbook directly to a path.
pub fn write_workbook_overlay(
    path: &std::path::Path,
    symbol: &str,
    rows: &[TradeLegRow],
    analysis: &Analysis,
    overlay: &Overlay,
    segments: &[(chrono::NaiveDate, chrono::NaiveDate)],
    skips: &[SkipInfo],
) -> Result<()> {
    let mut wb = Workbook::new();
    algotest::write_overlay_workbook(&mut wb, symbol, rows, analysis, overlay, segments, skips)?;
    wb.save(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_nonempty_workbook() {
        // Empty analysis still produces a valid workbook.
        let a = Analysis::default();
        let bytes = workbook_bytes("NIFTY", &[], &a, &[]).unwrap();
        // xlsx is a zip → starts with "PK".
        assert!(bytes.len() > 100);
        assert_eq!(&bytes[0..2], b"PK");
    }
}
