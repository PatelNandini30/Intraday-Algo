//! `ioptim` — parameter-sweep optimizer over `iengine`.
//!
//! Expands a base strategy across parameter axes (per-leg and global, mirroring
//! the AlgoTest optimizer), runs each combo in parallel (rayon) sharing one
//! read-only `DataStore` mmap (OOM-safety Layers 1 + 3), ranks by an objective,
//! and emits a master summary + per-combo XLSX bundled into a ZIP.
//!
//! The frontend expands each ticked parameter's min/max/step into an explicit
//! value list, so an `Axis` is just a (param, optional leg, value list). Methods:
//! Exhaustive (full grid), Random (seeded sample of the grid), Smart (seeded
//! sample — a pragmatic stand-in for AlgoTest's CMA-ES).

use std::io::Write;
use std::path::Path;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use idata::types::OptType;
use idata::DataStore;
use iengine::{
    analyze, run_backtest_aux, AuxStores, ExpiryType, Leg, OverallBasis, OverallLevel, OverallStop,
    SlBuffer, SpotAdjust, SpotDir, StopBasis, StopLevel, Strategy, StrikeBuffer, StrikeMode, Summary,
    TrailSpec,
};

/// Default optimizer combo cap (mirrors EOD `OPTIMIZE_MAX_COMBOS`).
pub const DEFAULT_MAX_COMBOS: usize = 100_000;

// ── Objectives ───────────────────────────────────────────────────────────────
/// Ranking objective (ranked descending). `MaxDdPct` is the least-negative DD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Objective {
    #[default]
    TotalPnlPct,
    Cagr,
    CarMdd,
    CarMddLive,
    MaxDdPct,
    RecoveryFactor,
    WinPct,
}

fn objective_value(o: Objective, s: &Summary) -> f64 {
    match o {
        Objective::TotalPnlPct => s.total_pnl_pct,
        Objective::Cagr => s.cagr,
        Objective::CarMdd => s.car_mdd,
        Objective::CarMddLive => {
            if s.live_dd_max != 0.0 {
                s.cagr / s.live_dd_max.abs()
            } else {
                0.0
            }
        }
        Objective::MaxDdPct => s.max_dd_pct,
        Objective::RecoveryFactor => {
            if s.max_dd_pct != 0.0 {
                s.total_pnl_pct / s.max_dd_pct.abs()
            } else {
                0.0
            }
        }
        Objective::WinPct => s.win_pct,
    }
}

// ── Sampling method ──────────────────────────────────────────────────────────
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Method {
    #[default]
    Exhaustive,
    Random {
        sample_n: usize,
        #[serde(default)]
        seed: u64,
    },
    /// Pragmatic stand-in for AlgoTest's CMA-ES: a seeded sample of the grid.
    Smart {
        sample_n: usize,
        #[serde(default)]
        seed: u64,
    },
}

// ── Spec ─────────────────────────────────────────────────────────────────────
/// One sweepable parameter. `param` is the axis id (see `apply`), `leg` targets
/// a single leg for per-leg params, `nums`/`strs` are the explicit value list.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Axis {
    pub param: String,
    #[serde(default)]
    pub leg: Option<usize>,
    #[serde(default)]
    pub nums: Vec<f64>,
    #[serde(default)]
    pub strs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OptimSpec {
    pub base: Strategy,
    pub from: chrono::NaiveDate,
    pub to: chrono::NaiveDate,
    /// Rich axis list (per-leg + global). The primary input from the UI.
    #[serde(default)]
    pub axes: Vec<Axis>,
    #[serde(default)]
    pub method: Method,
    #[serde(default)]
    pub objective: Objective,
    /// Optional NIFTY+Midcap overlay — each combo's XLSX gets the overlay sheets.
    #[serde(default)]
    pub midcap: Option<iengine::MidcapConfig>,

    // ── Legacy axes (back-compat with older specs / examples) ───────────────
    #[serde(default)]
    pub entry_dte: Vec<u32>,
    #[serde(default)]
    pub exit_dte: Vec<u32>,
    #[serde(default)]
    pub sl_pct: Vec<f64>,
    #[serde(default)]
    pub target_pct: Vec<f64>,
}

/// Resolve legacy `entry_dte/exit_dte/sl_pct/target_pct` into axes and append the
/// rich `axes`. Legacy SL/Target are global (applied to every leg).
fn all_axes(spec: &OptimSpec) -> Vec<Axis> {
    let mut out: Vec<Axis> = Vec::new();
    let push_nums = |out: &mut Vec<Axis>, param: &str, nums: Vec<f64>| {
        if !nums.is_empty() {
            out.push(Axis { param: param.into(), leg: None, nums, strs: vec![] });
        }
    };
    push_nums(&mut out, "entry_dte", spec.entry_dte.iter().map(|&v| v as f64).collect());
    push_nums(&mut out, "exit_dte", spec.exit_dte.iter().map(|&v| v as f64).collect());
    push_nums(&mut out, "all_sl", spec.sl_pct.clone());
    push_nums(&mut out, "all_target", spec.target_pct.clone());
    out.extend(spec.axes.iter().cloned());
    out
}

// ── Combos ───────────────────────────────────────────────────────────────────
/// One chosen value of one axis.
#[derive(Debug, Clone)]
pub struct Choice {
    pub param: String,
    pub leg: Option<usize>,
    pub num: Option<f64>,
    pub s: Option<String>,
}

/// One expanded parameter combination = one chosen value per active axis.
pub type Combo = Vec<Choice>;

fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

pub fn combo_label(combo: &Combo) -> String {
    if combo.is_empty() {
        return "base".to_string();
    }
    combo
        .iter()
        .map(|c| {
            let lg = c.leg.map(|l| format!("L{}", l + 1)).unwrap_or_default();
            let v = c.num.map(fmt_num).or_else(|| c.s.clone()).unwrap_or_default();
            format!("{}{}-{}", c.param, lg, v)
        })
        .collect::<Vec<_>>()
        .join("_")
}

fn axis_choices(a: &Axis) -> Vec<Choice> {
    if !a.strs.is_empty() {
        a.strs
            .iter()
            .map(|s| Choice { param: a.param.clone(), leg: a.leg, num: None, s: Some(s.clone()) })
            .collect()
    } else {
        a.nums
            .iter()
            .map(|&n| Choice { param: a.param.clone(), leg: a.leg, num: Some(n), s: None })
            .collect()
    }
}

/// Full cartesian grid over all (legacy + rich) axes.
fn full_grid(axes: &[Axis]) -> Vec<Combo> {
    let mut out: Vec<Combo> = vec![vec![]];
    for a in axes {
        let choices = axis_choices(a);
        if choices.is_empty() {
            continue;
        }
        let mut next = Vec::with_capacity(out.len() * choices.len());
        for base in &out {
            for ch in &choices {
                let mut c = base.clone();
                c.push(ch.clone());
                next.push(c);
            }
        }
        out = next;
    }
    out
}

/// Expand the spec into the final combo list (after the sampling method).
pub fn expand(spec: &OptimSpec) -> Vec<Combo> {
    let grid = full_grid(&all_axes(spec));
    match spec.method {
        Method::Exhaustive => {
            let mut g = grid;
            g.truncate(DEFAULT_MAX_COMBOS);
            g
        }
        Method::Random { sample_n, seed } | Method::Smart { sample_n, seed } => {
            sample(grid, sample_n, seed)
        }
    }
}

/// Seeded sample without replacement (deterministic xorshift, no extra deps).
fn sample(mut grid: Vec<Combo>, n: usize, seed: u64) -> Vec<Combo> {
    let n = n.min(grid.len());
    if n == 0 || n == grid.len() {
        grid.truncate(DEFAULT_MAX_COMBOS);
        return grid;
    }
    let mut state = if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed };
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    // Partial Fisher–Yates: first `n` slots hold a uniform sample.
    let len = grid.len();
    for i in 0..n {
        let j = i + (next() as usize) % (len - i);
        grid.swap(i, j);
    }
    grid.truncate(n);
    grid
}

// ── Apply ────────────────────────────────────────────────────────────────────
fn leg_mut(s: &mut Strategy, leg: Option<usize>, f: impl FnOnce(&mut Leg)) {
    if let Some(i) = leg {
        if let Some(l) = s.legs.get_mut(i) {
            f(l);
        }
    }
}

fn parse_strike_type(s: &str) -> Option<StrikeMode> {
    let s = s.trim().to_uppercase();
    if s == "ATM" {
        return Some(StrikeMode::Atm);
    }
    if let Some(n) = s.strip_prefix("OTM") {
        return n.trim().parse::<u32>().ok().map(StrikeMode::Otm);
    }
    if let Some(n) = s.strip_prefix("ITM") {
        return n.trim().parse::<u32>().ok().map(StrikeMode::Itm);
    }
    None
}

fn parse_expiry(s: &str) -> Option<ExpiryType> {
    match s.trim().to_uppercase().replace([' ', '-'], "_").as_str() {
        "WEEKLY" => Some(ExpiryType::Weekly),
        "NEXT_WEEKLY" | "NEXTWEEKLY" => Some(ExpiryType::NextWeekly),
        "MONTHLY" => Some(ExpiryType::Monthly),
        "NEXT_MONTHLY" | "NEXTMONTHLY" => Some(ExpiryType::NextMonthly),
        _ => None,
    }
}

fn parse_dir(s: &str) -> Option<SpotDir> {
    match s.trim().to_lowercase().as_str() {
        "rise" => Some(SpotDir::Rise),
        "fall" => Some(SpotDir::Fall),
        "both" => Some(SpotDir::Both),
        _ => None,
    }
}

fn pct_sl(v: f64) -> StopLevel {
    StopLevel { basis: StopBasis::Pct, value: v }
}

/// Apply a combo to the base strategy.
pub fn apply(base: &Strategy, combo: &Combo) -> Strategy {
    let mut s = base.clone();
    for ch in combo {
        let num = ch.num;
        match ch.param.as_str() {
            // ── Global entry / exit ──────────────────────────────────────────
            "entry_dte" => {
                if let Some(v) = num {
                    for l in &mut s.legs {
                        l.entry.days_before_expiry = v as u32;
                    }
                }
            }
            "exit_dte" => {
                if let Some(v) = num {
                    for l in &mut s.legs {
                        l.exit.days_before_expiry = v as u32;
                    }
                }
            }
            "min_days" => {
                if let Some(v) = num {
                    s.rollover_min_days = Some(v as u32);
                }
            }
            // ── Global risk ──────────────────────────────────────────────────
            "slippage" => {
                if let Some(v) = num {
                    s.slippage_pct = v;
                }
            }
            "overall_sl" => {
                if let Some(v) = num {
                    let o = s.overall.get_or_insert(OverallStop::default());
                    o.sl = Some(OverallLevel { basis: OverallBasis::UnderlyingPct, value: v });
                }
            }
            "overall_target" => {
                if let Some(v) = num {
                    let o = s.overall.get_or_insert(OverallStop::default());
                    o.target = Some(OverallLevel { basis: OverallBasis::UnderlyingPct, value: v });
                }
            }
            // ── Spot adjustment ──────────────────────────────────────────────
            "spot_adjust_pct" => {
                if let Some(v) = num {
                    let sa = s.spot_adjust.get_or_insert(SpotAdjust {
                        dir: SpotDir::Both,
                        basis: StopBasis::UnderlyingPct,
                        value: v,
                        reentry: false,
                        max_reentries: None,
                    });
                    sa.value = v;
                }
            }
            "spot_adjust_dir" => {
                if let Some(d) = ch.s.as_deref().and_then(parse_dir) {
                    let sa = s.spot_adjust.get_or_insert(SpotAdjust {
                        dir: SpotDir::Both,
                        basis: StopBasis::UnderlyingPct,
                        value: 1.0,
                        reentry: false,
                        max_reentries: None,
                    });
                    sa.dir = d;
                }
            }
            // ── Global buffer strike (all legs) ──────────────────────────────
            "buffer_strike" => {
                if let Some(v) = num {
                    for l in &mut s.legs {
                        l.strike_buffer = Some(StrikeBuffer { pct: v });
                    }
                }
            }
            // ── Legacy global SL / Target (all legs) ─────────────────────────
            "all_sl" => {
                if let Some(v) = num {
                    for l in &mut s.legs {
                        l.stop.sl = Some(pct_sl(v));
                    }
                }
            }
            "all_target" => {
                if let Some(v) = num {
                    for l in &mut s.legs {
                        l.stop.target = Some(pct_sl(v));
                    }
                }
            }
            // ── Per-leg risk ─────────────────────────────────────────────────
            "leg_sl" => leg_mut(&mut s, ch.leg, |l| {
                if let Some(v) = num {
                    l.stop.sl = Some(pct_sl(v));
                }
            }),
            "leg_target" => leg_mut(&mut s, ch.leg, |l| {
                if let Some(v) = num {
                    l.stop.target = Some(pct_sl(v));
                }
            }),
            "leg_sl_buffer" => leg_mut(&mut s, ch.leg, |l| {
                let b = l
                    .stop
                    .sl_buffer
                    .get_or_insert(SlBuffer { basis: StopBasis::Pct, value: 0.0, buffer_pct: 1.0 });
                if let Some(v) = num {
                    b.value = v;
                }
            }),
            "leg_sl_buffer_pct" => leg_mut(&mut s, ch.leg, |l| {
                let b = l
                    .stop
                    .sl_buffer
                    .get_or_insert(SlBuffer { basis: StopBasis::Pct, value: 30.0, buffer_pct: 1.0 });
                if let Some(v) = num {
                    b.buffer_pct = v;
                }
            }),
            "leg_trail_trigger" => leg_mut(&mut s, ch.leg, |l| {
                let t = l
                    .stop
                    .trail
                    .get_or_insert(TrailSpec { basis: StopBasis::Pct, trigger: 0.0, trail: 10.0 });
                if let Some(v) = num {
                    t.trigger = v;
                }
            }),
            "leg_trail_move" => leg_mut(&mut s, ch.leg, |l| {
                let t = l
                    .stop
                    .trail
                    .get_or_insert(TrailSpec { basis: StopBasis::Pct, trigger: 20.0, trail: 0.0 });
                if let Some(v) = num {
                    t.trail = v;
                }
            }),
            // ── Per-leg strike ───────────────────────────────────────────────
            "leg_strike_pct" => leg_mut(&mut s, ch.leg, |l| {
                if let Some(v) = num {
                    // AlgoTest: positive = OTM, negative = ITM (for that leg).
                    let otm = if matches!(l.opt_type, OptType::Ce) { 1i8 } else { -1i8 };
                    let dir = if v >= 0.0 { otm } else { -otm };
                    l.strike = StrikeMode::PctOfAtm { pct: v.abs(), dir };
                }
            }),
            "leg_strike_type" => leg_mut(&mut s, ch.leg, |l| {
                if let Some(m) = ch.s.as_deref().and_then(parse_strike_type) {
                    l.strike = m;
                }
            }),
            "leg_expiry" => leg_mut(&mut s, ch.leg, |l| {
                if let Some(e) = ch.s.as_deref().and_then(parse_expiry) {
                    l.expiry = e;
                }
            }),
            _ => {}
        }
    }
    s
}

// ── Run ──────────────────────────────────────────────────────────────────────
/// Result of one combo.
#[derive(Debug, Clone)]
pub struct ComboResult {
    pub label: String,
    pub summary: Summary,
}

fn rank(results: &mut [ComboResult], obj: Objective) {
    results.sort_by(|a, b| {
        objective_value(obj, &b.summary)
            .partial_cmp(&objective_value(obj, &a.summary))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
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
            Some(ComboResult { label: combo_label(c), summary: a.summary })
        })
        .collect();
    rank(&mut results, spec.objective);
    results
}

/// CAR/MDD-live and recovery factor for CSV/reporting.
fn car_mdd_live(s: &Summary) -> f64 {
    if s.live_dd_max != 0.0 {
        s.cagr / s.live_dd_max.abs()
    } else {
        0.0
    }
}
fn recovery_factor(s: &Summary) -> f64 {
    if s.max_dd_pct != 0.0 {
        s.total_pnl_pct / s.max_dd_pct.abs()
    } else {
        0.0
    }
}

/// Master-summary CSV (one row per combo, ranked).
pub fn master_summary_csv(results: &[ComboResult]) -> String {
    let mut out = String::from(
        "combo,trades,total_pnl_pts,total_pnl_pct,win_pct,max_dd_pct,cagr,car_mdd,car_mdd_live,\
         live_dd_max,recovery_factor,expectancy,profit_factor\n",
    );
    for r in results {
        let s = &r.summary;
        out.push_str(&format!(
            "{},{},{:.2},{:.4},{:.2},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4}\n",
            r.label,
            s.num_trades,
            s.total_pnl,
            s.total_pnl_pct,
            s.win_pct,
            s.max_dd_pct,
            s.cagr,
            s.car_mdd,
            car_mdd_live(s),
            s.live_dd_max,
            recovery_factor(s),
            s.expectancy,
            s.profit_factor,
        ));
    }
    out
}

/// Run the sweep and write a ZIP with the master summary + per-combo XLSX.
pub fn run_to_zip(
    store: &DataStore,
    spec: &OptimSpec,
    zip_path: &Path,
    aux: &AuxStores,
    midcap_store: Option<&DataStore>,
) -> anyhow::Result<Vec<ComboResult>> {
    let combos = expand(spec);
    let mut computed: Vec<(String, Summary, Vec<u8>)> = combos
        .par_iter()
        .filter_map(|c| {
            let strat = apply(&spec.base, c);
            let res = run_backtest_aux(store, &strat, spec.from, spec.to, aux).ok()?;
            let a = analyze(&res.rows);
            let bytes = match (&spec.midcap, midcap_store) {
                (Some(cfg), Some(ms)) => {
                    let ov = iengine::compute_overlay(&a, &res.rows, ms, cfg);
                    let segs = strat.filter.as_ref().map(|f| f.segments.clone()).unwrap_or_default();
                    ireport::workbook_bytes_overlay(&strat.symbol, &res.rows, &a, &ov, &segs, &res.skips).ok()?
                }
                _ => ireport::workbook_bytes(&strat.symbol, &res.rows, &a, &res.skips).ok()?,
            };
            Some((combo_label(c), a.summary, bytes))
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

    fn leg(opt: OptType) -> Leg {
        Leg {
            segment: iengine::Segment::Options,
            opt_type: opt,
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
        }
    }

    fn base() -> Strategy {
        Strategy {
            symbol: "NIFTY".into(),
            lot_size: 75,
            slippage_pct: 0.0,
            legs: vec![leg(OptType::Ce), leg(OptType::Pe)],
            overall: None,
            filter: None,
            spot_adjust: None,
            rollover_min_days: None,
            rollover_reentry: false,
            square_off: Default::default(),
            rollover_strike_mode: Default::default(),
        }
    }

    fn spec_with(axes: Vec<Axis>, method: Method) -> OptimSpec {
        OptimSpec {
            base: base(),
            from: chrono::NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
            to: chrono::NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
            axes,
            method,
            objective: Objective::TotalPnlPct,
            midcap: None,
            entry_dte: vec![],
            exit_dte: vec![],
            sl_pct: vec![],
            target_pct: vec![],
        }
    }

    #[test]
    fn grid_is_cartesian() {
        let spec = spec_with(
            vec![
                Axis { param: "leg_sl".into(), leg: Some(0), nums: vec![20.0, 40.0, 60.0], strs: vec![] },
                Axis { param: "entry_dte".into(), leg: None, nums: vec![1.0, 2.0], strs: vec![] },
            ],
            Method::Exhaustive,
        );
        assert_eq!(expand(&spec).len(), 3 * 2);
    }

    #[test]
    fn per_leg_apply_targets_one_leg() {
        let combo = vec![Choice { param: "leg_sl".into(), leg: Some(1), num: Some(40.0), s: None }];
        let s = apply(&base(), &combo);
        assert_eq!(s.legs[0].stop.sl, None); // leg 0 untouched
        assert_eq!(s.legs[1].stop.sl, Some(pct_sl(40.0)));
    }

    #[test]
    fn strike_pct_sign_maps_to_otm() {
        // +1% on a CE leg → above spot (dir +1); on a PE leg → below (dir -1).
        let s = apply(
            &base(),
            &vec![
                Choice { param: "leg_strike_pct".into(), leg: Some(0), num: Some(1.0), s: None },
                Choice { param: "leg_strike_pct".into(), leg: Some(1), num: Some(1.0), s: None },
            ],
        );
        assert_eq!(s.legs[0].strike, StrikeMode::PctOfAtm { pct: 1.0, dir: 1 });
        assert_eq!(s.legs[1].strike, StrikeMode::PctOfAtm { pct: 1.0, dir: -1 });
    }

    #[test]
    fn enum_axes_parse() {
        let s = apply(
            &base(),
            &vec![
                Choice { param: "leg_strike_type".into(), leg: Some(0), num: None, s: Some("OTM2".into()) },
                Choice { param: "leg_expiry".into(), leg: Some(0), num: None, s: Some("MONTHLY".into()) },
                Choice { param: "spot_adjust_dir".into(), leg: None, num: None, s: Some("fall".into()) },
            ],
        );
        assert_eq!(s.legs[0].strike, StrikeMode::Otm(2));
        assert_eq!(s.legs[0].expiry, ExpiryType::Monthly);
        assert_eq!(s.spot_adjust.unwrap().dir, SpotDir::Fall);
    }

    #[test]
    fn random_sample_is_deterministic_and_subset() {
        let axes = vec![Axis {
            param: "leg_sl".into(),
            leg: Some(0),
            nums: (1..=100).map(|i| i as f64).collect(),
            strs: vec![],
        }];
        let a = expand(&spec_with(axes.clone(), Method::Random { sample_n: 10, seed: 7 }));
        let b = expand(&spec_with(axes, Method::Random { sample_n: 10, seed: 7 }));
        assert_eq!(a.len(), 10);
        let la: Vec<String> = a.iter().map(combo_label).collect();
        let lb: Vec<String> = b.iter().map(combo_label).collect();
        assert_eq!(la, lb); // same seed → same sample
    }

    #[test]
    fn legacy_fields_still_expand() {
        let mut spec = spec_with(vec![], Method::Exhaustive);
        spec.entry_dte = vec![1, 2];
        spec.sl_pct = vec![30.0, 50.0];
        assert_eq!(expand(&spec).len(), 2 * 2);
    }
}
