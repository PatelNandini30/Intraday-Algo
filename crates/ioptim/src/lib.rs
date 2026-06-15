//! `ioptim` — parameter-sweep optimizer over `iengine`.
//!
//! Expands a base strategy across parameter axes, runs each combo in parallel
//! (rayon) sharing one read-only `DataStore` mmap (no per-combo data copy;
//! OOM-safety Layers 1 + 3), ranks by an objective, and emits a master summary
//! + per-combo XLSX bundled into a ZIP.

use std::io::Write;
use std::path::Path;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use iengine::{analyze, run_backtest_aux, AuxStores, Strategy, StopBasis, StopLevel, Summary};
use idata::DataStore;

/// Default optimizer combo cap (mirrors EOD `OPTIMIZE_MAX_COMBOS`).
pub const DEFAULT_MAX_COMBOS: usize = 100_000;

/// Ranking objective.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Objective {
    TotalPnlPct,
    Cagr,
    CarMdd,
}

impl Default for Objective {
    fn default() -> Self {
        Objective::TotalPnlPct
    }
}

fn objective_value(o: Objective, s: &Summary) -> f64 {
    match o {
        Objective::TotalPnlPct => s.total_pnl_pct,
        Objective::Cagr => s.cagr,
        Objective::CarMdd => s.car_mdd,
    }
}

/// Sweep axes. An empty `Vec` means "leave the base value untouched".
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OptimSpec {
    pub base: Strategy,
    pub from: chrono::NaiveDate,
    pub to: chrono::NaiveDate,
    #[serde(default)]
    pub entry_dte: Vec<u32>,
    #[serde(default)]
    pub exit_dte: Vec<u32>,
    #[serde(default)]
    pub sl_pct: Vec<f64>,
    #[serde(default)]
    pub target_pct: Vec<f64>,
    #[serde(default)]
    pub objective: Objective,
    /// Optional NIFTY+Midcap overlay — when set, each combo's XLSX gets a
    /// Combined (Midcap) sheet, identical to the standalone backtest.
    #[serde(default)]
    pub midcap: Option<iengine::MidcapConfig>,
}

/// One expanded parameter combination.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Combo {
    pub entry_dte: Option<u32>,
    pub exit_dte: Option<u32>,
    pub sl_pct: Option<f64>,
    pub target_pct: Option<f64>,
}

impl Combo {
    pub fn label(&self) -> String {
        let mut p = Vec::new();
        if let Some(v) = self.entry_dte {
            p.push(format!("edte{v}"));
        }
        if let Some(v) = self.exit_dte {
            p.push(format!("xdte{v}"));
        }
        if let Some(v) = self.sl_pct {
            p.push(format!("sl{v}"));
        }
        if let Some(v) = self.target_pct {
            p.push(format!("tgt{v}"));
        }
        if p.is_empty() {
            "base".to_string()
        } else {
            p.join("_")
        }
    }
}

/// Cartesian product of the non-empty axes.
pub fn expand(spec: &OptimSpec) -> Vec<Combo> {
    let edte: Vec<Option<u32>> = opt_axis_u32(&spec.entry_dte);
    let xdte: Vec<Option<u32>> = opt_axis_u32(&spec.exit_dte);
    let sl: Vec<Option<f64>> = opt_axis_f64(&spec.sl_pct);
    let tgt: Vec<Option<f64>> = opt_axis_f64(&spec.target_pct);

    let mut out = Vec::new();
    for &e in &edte {
        for &x in &xdte {
            for &s in &sl {
                for &t in &tgt {
                    out.push(Combo { entry_dte: e, exit_dte: x, sl_pct: s, target_pct: t });
                }
            }
        }
    }
    out
}

fn opt_axis_u32(v: &[u32]) -> Vec<Option<u32>> {
    if v.is_empty() {
        vec![None]
    } else {
        v.iter().map(|x| Some(*x)).collect()
    }
}
fn opt_axis_f64(v: &[f64]) -> Vec<Option<f64>> {
    if v.is_empty() {
        vec![None]
    } else {
        v.iter().map(|x| Some(*x)).collect()
    }
}

/// Apply a combo to the base strategy (overrides applied to every leg).
pub fn apply(base: &Strategy, c: &Combo) -> Strategy {
    let mut s = base.clone();
    for leg in &mut s.legs {
        if let Some(v) = c.entry_dte {
            leg.entry.days_before_expiry = v;
        }
        if let Some(v) = c.exit_dte {
            leg.exit.days_before_expiry = v;
        }
        if let Some(v) = c.sl_pct {
            leg.stop.sl = Some(StopLevel { basis: StopBasis::Pct, value: v });
        }
        if let Some(v) = c.target_pct {
            leg.stop.target = Some(StopLevel { basis: StopBasis::Pct, value: v });
        }
    }
    s
}

/// Result of one combo.
#[derive(Debug, Clone)]
pub struct ComboResult {
    pub label: String,
    pub summary: Summary,
}

/// Run the sweep in parallel; returns combos ranked by objective (desc).
pub fn run(store: &DataStore, spec: &OptimSpec, aux: &AuxStores) -> Vec<ComboResult> {
    let combos = expand(spec);
    let mut results: Vec<ComboResult> = combos
        .par_iter()
        .filter_map(|c| {
            let strat = apply(&spec.base, c);
            let res = run_backtest_aux(store, &strat, spec.from, spec.to, aux).ok()?;
            let a = analyze(&res.rows);
            Some(ComboResult { label: c.label(), summary: a.summary })
        })
        .collect();
    let obj = spec.objective;
    results.sort_by(|a, b| {
        objective_value(obj, &b.summary)
            .partial_cmp(&objective_value(obj, &a.summary))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    results
}

/// Master-summary CSV (one row per combo, ranked).
pub fn master_summary_csv(results: &[ComboResult]) -> String {
    let mut out = String::from(
        "combo,trades,total_pnl_pts,total_pnl_pct,win_pct,max_dd_pct,cagr,car_mdd,live_dd_max\n",
    );
    for r in results {
        let s = &r.summary;
        out.push_str(&format!(
            "{},{},{:.2},{:.4},{:.2},{:.4},{:.4},{:.4},{:.4}\n",
            r.label,
            s.num_trades,
            s.total_pnl,
            s.total_pnl_pct,
            s.win_pct,
            s.max_dd_pct,
            s.cagr,
            s.car_mdd,
            s.live_dd_max
        ));
    }
    out
}

/// Run the sweep and write a ZIP with the master summary + per-combo XLSX.
/// `midcap_store` (the NIFTY-Midcap overlay index) makes each combo's XLSX carry
/// a Combined (Midcap) sheet — identical to the standalone backtest export.
pub fn run_to_zip(
    store: &DataStore,
    spec: &OptimSpec,
    zip_path: &Path,
    aux: &AuxStores,
    midcap_store: Option<&DataStore>,
) -> anyhow::Result<Vec<ComboResult>> {
    let combos = expand(spec);
    // Parallel: each combo yields (label, summary, xlsx bytes).
    let mut computed: Vec<(String, Summary, Vec<u8>)> = combos
        .par_iter()
        .filter_map(|c| {
            let strat = apply(&spec.base, c);
            let res = run_backtest_aux(store, &strat, spec.from, spec.to, aux).ok()?;
            let a = analyze(&res.rows);
            // Combined sheet when both the overlay config and store are present.
            let bytes = match (&spec.midcap, midcap_store) {
                (Some(cfg), Some(ms)) => {
                    let ov = iengine::compute_overlay(&a, &res.rows, ms, cfg);
                    ireport::workbook_bytes_overlay(&strat.symbol, &res.rows, &a, &ov).ok()?
                }
                _ => ireport::workbook_bytes(&strat.symbol, &res.rows, &a).ok()?,
            };
            Some((c.label(), a.summary, bytes))
        })
        .collect();

    let obj = spec.objective;
    computed.sort_by(|a, b| {
        objective_value(obj, &b.1)
            .partial_cmp(&objective_value(obj, &a.1))
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let results: Vec<ComboResult> =
        computed.iter().map(|(l, s, _)| ComboResult { label: l.clone(), summary: s.clone() }).collect();

    // Write the zip (sequential; bounded by total xlsx size on disk).
    let file = std::fs::File::create(zip_path)?;
    let mut zip = zip::ZipWriter::new(file);
    let opts: zip::write::FileOptions<()> =
        zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    zip.start_file("summary.csv", opts)?;
    zip.write_all(master_summary_csv(&results).as_bytes())?;
    for (label, _, bytes) in &computed {
        zip.start_file(format!("tradesheets/{label}.xlsx"), opts)?;
        zip.write_all(bytes)?;
    }
    zip.finish()?;
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use iengine::{ExpiryType, Leg, StopSpec, StrikeMode, TimingSpec};
    use idata::types::{OptType, PosSide};

    fn base() -> Strategy {
        Strategy {
            symbol: "NIFTY".into(),
            lot_size: 75,
            slippage_pct: 0.0,
            legs: vec![Leg {
                segment: iengine::Segment::Options,
                opt_type: OptType::Ce,
                side: PosSide::Sell,
                lots: 1,
                expiry: ExpiryType::Weekly,
                strike: StrikeMode::Atm,
                entry: TimingSpec { days_before_expiry: 1, minute_of_day: 567 },
                exit: TimingSpec { days_before_expiry: 0, minute_of_day: 915 },
                stop: StopSpec::default(),
                re_entry: None,
                ul_hypothetical: false,
                ul_cost: 0.0,
                strike_gap: 0.0,
                strike_buffer: None,
            }],
            overall: None,
            filter: None,
            spot_adjust: None,
            rollover_min_days: None,
            rollover_reentry: false,
            square_off: Default::default(),
            rollover_strike_mode: Default::default(),
        }
    }

    #[test]
    fn expand_cartesian() {
        let spec = OptimSpec {
            base: base(),
            from: chrono::NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
            to: chrono::NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
            entry_dte: vec![1, 2],
            exit_dte: vec![0],
            sl_pct: vec![30.0, 50.0],
            target_pct: vec![],
            objective: Objective::TotalPnlPct,
            midcap: None,
        };
        let combos = expand(&spec);
        assert_eq!(combos.len(), 2 * 1 * 2 * 1); // entry×exit×sl×(target=none)
    }

    #[test]
    fn apply_overrides() {
        let c = Combo { entry_dte: Some(3), exit_dte: None, sl_pct: Some(40.0), target_pct: None };
        let s = apply(&base(), &c);
        assert_eq!(s.legs[0].entry.days_before_expiry, 3);
        assert_eq!(s.legs[0].exit.days_before_expiry, 0); // untouched
        assert_eq!(s.legs[0].stop.sl, Some(StopLevel { basis: StopBasis::Pct, value: 40.0 }));
        assert_eq!(c.label(), "edte3_sl40");
    }
}
