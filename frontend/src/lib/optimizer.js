// Optimizer parameter schema (mirrors AlgoTest strategyParamSchema.js) and the
// helpers that expand it into a flat, per-leg-resolved parameter list.
const _r = (min, max, step) => ({ kind: "range", min, max, step });
const _e = (values) => ({ kind: "enum", values });
const _STRIKE_TYPES = ["ATM", ...Array.from({ length: 10 }, (_, i) => `ITM${i + 1}`), ...Array.from({ length: 10 }, (_, i) => `OTM${i + 1}`)];

export const OPT_SCHEMA = [
  { group: "Per-Leg — Risk", forLeg: true, items: [
    { param: "leg_sl", label: "Stop Loss value", unit: "% / pts", ..._r(10, 100, 10) },
    { param: "leg_target", label: "Target Profit value", unit: "% / pts", ..._r(20, 200, 20) },
    { param: "leg_sl_buffer", label: "SL-with-Buffer value", unit: "%", ..._r(10, 60, 10) },
    { param: "leg_sl_buffer_pct", label: "SL-with-Buffer buffer %", unit: "%", ..._r(1, 10, 1) },
    { param: "leg_trail_trigger", label: "Trail SL — Trigger", unit: "%", ..._r(5, 50, 5) },
    { param: "leg_trail_move", label: "Trail SL — Move", unit: "%", ..._r(1, 20, 2) },
  ] },
  { group: "Per-Leg — Strike", forLeg: true, items: [
    { param: "leg_strike_pct", label: "Strike offset (pct_of_atm value)", unit: "%", ..._r(-5, 5, 0.5) },
    { param: "leg_strike_type", label: "Strike type (enum)", ..._e(_STRIKE_TYPES) },
    { param: "leg_expiry", label: "Expiry window", ..._e(["WEEKLY", "NEXT_WEEKLY", "MONTHLY", "NEXT_MONTHLY"]) },
  ] },
  { group: "Global — Entry / Exit", forLeg: false, items: [
    { param: "entry_dte", label: "Entry DTE", unit: "days", ..._r(0, 10, 1) },
    { param: "exit_dte", label: "Exit DTE", unit: "days", ..._r(0, 10, 1) },
    { param: "min_days", label: "Min days to entry", unit: "days", ..._r(0, 5, 1) },
  ] },
  { group: "Global — Risk", forLeg: false, items: [
    { param: "overall_sl", label: "Overall SL value", unit: "% / pts", ..._r(1, 10, 1) },
    { param: "overall_target", label: "Overall Target value", unit: "% / pts", ..._r(1, 20, 1) },
    { param: "slippage", label: "Slippage %", unit: "%", ..._r(0, 0.5, 0.05) },
  ] },
  { group: "Global — Spot Adjustment", forLeg: false, items: [
    { param: "spot_adjust_pct", label: "Spot Adjustment %", unit: "%", ..._r(0.5, 5, 0.5) },
    { param: "spot_adjust_dir", label: "Spot Adjustment direction", ..._e(["rise", "fall", "both"]) },
  ] },
  { group: "Global — Buffer Strike", forLeg: false, items: [
    { param: "buffer_strike", label: "Buffer strike value", unit: "% / pts", ..._r(0.5, 5, 0.5) },
  ] },
];

export const OPT_OBJECTIVES = [
  ["TotalPnlPct", "Net P&L (Sum %)"], ["Cagr", "CAGR (Options)"], ["CarMdd", "CAR / MDD Booked"],
  ["CarMddLive", "CAR / MDD Live"], ["MaxDdPct", "Max DD % (least)"],
  ["RecoveryFactor", "Recovery Factor"], ["WinPct", "Win %"],
];

// Resolve [Leg N] placeholders → flat list of params keyed by `param` (global)
// or `param@leg` (per-leg).
export function expandOptSchema(nLegs) {
  const out = [];
  for (const grp of OPT_SCHEMA) {
    if (!grp.forLeg) {
      for (const it of grp.items) out.push({ ...it, leg: null, key: it.param, group: grp.group });
      continue;
    }
    for (let i = 0; i < nLegs; i++) {
      for (const it of grp.items) {
        out.push({ ...it, leg: i, key: `${it.param}@${i}`, label: `${it.label} (Leg ${i + 1})`, group: grp.group });
      }
    }
  }
  return out;
}

export function expandRange(min, max, step) {
  min = Number(min); max = Number(max); step = Number(step);
  if (isNaN(min) || isNaN(max)) return [];
  if (!(step > 0) || max < min) return isNaN(min) ? [] : [min];
  const n = Math.floor((max - min) / step + 1e-9) + 1;
  const out = [];
  for (let i = 0; i < n && i < 10000; i++) out.push(+(min + i * step).toFixed(6));
  return out;
}

// Number of values a ticked param contributes.
export function optValueCount(item, cfg) {
  if (item.kind === "enum") return (cfg.values || []).length;
  return expandRange(cfg.min, cfg.max, cfg.step).length;
}
