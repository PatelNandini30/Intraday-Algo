import React, { useState, useEffect, useMemo } from "react";
import { Plus, Trash2, Play, Sun, Moon, Clock, Download, Sliders, X } from "lucide-react";
import {
  AreaChart, Area, XAxis, YAxis, Tooltip, ResponsiveContainer, ReferenceLine,
} from "recharts";

const toMin = (hhmm) => { const [h, m] = hhmm.split(":").map(Number); return h * 60 + m; };
const num = (v, d = 2) => (v == null || isNaN(v) ? "-" : Number(v).toFixed(d));
const cls = (v) => (v >= 0 ? "pos" : "neg");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const parseNums = (str) => (str || "").split(",").map((x) => x.trim()).filter(Boolean).map(Number).filter((x) => !isNaN(x));
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

const INDEXES = ["NIFTY", "MIDCPNIFTY", "BANKNIFTY", "FINNIFTY"];
const EXPIRIES = [["Weekly", "Weekly"], ["NextWeekly", "Next Weekly"], ["Monthly", "Monthly"], ["NextMonthly", "Next Monthly"]];
// AlgoTest strike-gap options (StrikeIntervalSelect): 50 / 100. 0 = auto (derive from index).
const STRIKE_GAPS = [[0, "Auto"], [50, "50"], [100, "100"]];
const CRITERIA = [
  ["strike_type", "Strike Type"], ["closest_premium", "Closest Premium"],
  ["premium_gte", "Premium ≥"], ["premium_lte", "Premium ≤"], ["premium_range", "Premium Range"],
  ["straddle_width", "Straddle Width"], ["pct_of_atm", "% of ATM"], ["atm_straddle_prem_pct", "ATM Straddle Premium %"],
  ["synthetic_future", "Synthetic Future"],
];
const STRIKE_TYPES = (() => {
  const a = [];
  for (let i = 20; i >= 1; i--) a.push("ITM " + i);
  a.push("ATM");
  for (let i = 1; i <= 20; i++) a.push("OTM " + i);
  return a;
})();

const newLeg = (opt = "Ce", side = "Sell") => ({
  segment: "Options", side, lots: 1, opt, expiry: "Weekly",
  criteria: "strike_type", strikeType: "ATM",
  premium: 50, lower: 30, upper: 100, mult: 0.5, dir: 1, pct: 2,
  slOn: false, slBasis: "Pct", slVal: 30,
  tgtOn: false, tgtBasis: "Pct", tgtVal: 40,
  trOn: false, trBasis: "Pct", trTrigger: 20, trTrail: 10,
  slbOn: false, slbBasis: "Pct", slbVal: 30, slbBuf: 1,
  beOn: false, beBasis: "Pct", beVal: 20,
  reOn: false, reSlCount: 1, reMode: "Asap", reFresh: true,
  reTgtOn: false, reTgtCount: 1, reTgtMode: "Asap",
  lazyOpt: "Pe", lazySide: "Buy", lazyStrike: "ATM",
  strikeGap: 0, bufOn: false, bufPct: 0,
  ulHypo: false, ulCost: 1.0,
});

const strikeTypeJSON = (t) => {
  if (t === "ATM") return "Atm";
  const [k, n] = t.split(" ");
  return k === "OTM" ? { Otm: Number(n) } : { Itm: Number(n) };
};

function buildStrike(l) {
  switch (l.criteria) {
    case "strike_type": {
      if (l.strikeType === "ATM") return "Atm";
      const [k, n] = l.strikeType.split(" ");
      return k === "OTM" ? { Otm: Number(n) } : { Itm: Number(n) };
    }
    case "closest_premium": return { ClosestPremium: Number(l.premium) };
    case "premium_gte": return { PremiumGte: Number(l.premium) };
    case "premium_lte": return { PremiumLte: Number(l.premium) };
    case "premium_range": return { PremiumRange: { lower: Number(l.lower), upper: Number(l.upper) } };
    case "straddle_width": return { StraddleWidth: { mult: Number(l.mult), dir: Number(l.dir) } };
    case "pct_of_atm": return { PctOfAtm: { pct: Number(l.pct), dir: Number(l.dir) } };
    case "atm_straddle_prem_pct": return { AtmStraddlePremPct: Number(l.pct) };
    case "synthetic_future": return "SyntheticFuture";
    default: return "Atm";
  }
}

function buildStrategy(s) {
  const entry = { days_before_expiry: Number(s.entryDte), minute_of_day: toMin(s.entryTime) };
  const exit = { days_before_expiry: Number(s.exitDte), minute_of_day: toMin(s.exitTime) };
  const legs = s.legs.map((l) => ({
    segment: l.segment || "Options",
    ul_hypothetical: (l.segment && l.segment !== "Options") ? !!l.ulHypo : false,
    ul_cost: (l.segment && l.segment !== "Options" && l.ulHypo) ? Number(l.ulCost) || 0 : 0,
    opt_type: l.opt, side: l.side, lots: Number(l.lots), expiry: l.expiry, strike: buildStrike(l), entry, exit,
    stop: {
      sl: l.slOn ? { basis: l.slBasis, value: Number(l.slVal) } : null,
      target: l.tgtOn ? { basis: l.tgtBasis, value: Number(l.tgtVal) } : null,
      trail: l.trOn ? { basis: l.trBasis, trigger: Number(l.trTrigger), trail: Number(l.trTrail) } : null,
      sl_buffer: l.slbOn ? { basis: l.slbBasis, value: Number(l.slbVal), buffer_pct: Number(l.slbBuf) } : null,
      breakeven: l.beOn ? { basis: l.beBasis, trigger: Number(l.beVal) } : null,
    },
    re_entry: (l.reOn || l.reTgtOn) ? {
      fresh: l.reFresh,
      sl_count: l.reOn ? Number(l.reSlCount) : 0,
      sl_mode: l.reMode,
      target_count: l.reTgtOn ? Number(l.reTgtCount) : 0,
      target_mode: l.reTgtMode,
      ...((l.reMode === "Lazy" || l.reTgtMode === "Lazy") ? {
        lazy_opt: l.lazyOpt, lazy_side: l.lazySide, lazy_strike: strikeTypeJSON(l.lazyStrike),
      } : {}),
    } : null,
    strike_gap: Number(l.strikeGap) || 0,
    strike_buffer: l.bufOn ? { pct: Number(l.bufPct) } : null,
  }));
  const overall = (s.ovSlOn || s.ovTgtOn) ? {
    sl: s.ovSlOn ? { basis: s.ovBasis, value: Number(s.ovSlVal) } : null,
    target: s.ovTgtOn ? { basis: s.ovBasis, value: Number(s.ovTgtVal) } : null,
  } : null;
  const fixed = s.fixedDates || [];
  const ranges = s.fixedRanges || [];
  // When patches (ranges) are present they drive entry via `segments`; the
  // allow-list must stay empty so it doesn't also gate the in-patch re-entries.
  const filter = (fixed.length || ranges.length)
    ? { weekdays: [], allow_dates: ranges.length ? [] : fixed, block_dates: [], segments: ranges }
    : null;
  const spot_adjust = s.saOn ? {
    dir: s.saDir, basis: s.saBasis, value: Number(s.saVal), reentry: !!s.saReentry,
    max_reentries: (s.saReentry && s.saMaxRe !== "unlimited") ? Number(s.saMaxRe) : null,
  } : null;
  return { symbol: s.symbol, lot_size: Number(s.lotSize), slippage_pct: Number(s.slippage), overall, filter, spot_adjust, rollover_min_days: null, rollover_reentry: !!s.rollOn, rollover_strike_mode: s.rollStrike, square_off: s.squareOff, legs };
}

const Seg = ({ value, onChange, options, cls2 = "" }) => (
  <div className={"seg " + cls2}>
    {options.map(([v, t]) => (
      <button key={v} className={(value === v ? "on " : "") + (cls2 && v.toLowerCase())} onClick={() => onChange(v)}>{t}</button>
    ))}
  </div>
);
const Toggle = ({ on, set, label }) => (
  <span className={"tog " + (on ? "on" : "")} onClick={() => set(!on)}>
    <span className="sw" /> {label}
  </span>
);
const Basis = ({ v, on, pts = true, ul = false }) => (
  <select value={v} onChange={(e) => on(e.target.value)}>
    <option value="Pct">%</option>{pts && <option value="Points">pts</option>}
    {ul && <option value="UnderlyingPct">spot %</option>}
    {ul && <option value="UnderlyingPts">spot pts</option>}
  </select>
);
const RE_MODES = [["Asap", "ASAP"], ["AsapRev", "ASAP Reverse"], ["Momentum", "Momentum"], ["MomentumRev", "Momentum Rev"], ["Lazy", "Lazy"]];

// ── Optimizer schema (mirrors AlgoTest strategyParamSchema.js) ───────────────
const _r = (min, max, step) => ({ kind: "range", min, max, step });
const _e = (values) => ({ kind: "enum", values });
const _STRIKE_TYPES = ["ATM", ...Array.from({ length: 10 }, (_, i) => `ITM${i + 1}`), ...Array.from({ length: 10 }, (_, i) => `OTM${i + 1}`)];
const OPT_SCHEMA = [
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
const OPT_OBJECTIVES = [
  ["TotalPnlPct", "Net P&L (Sum %)"], ["Cagr", "CAGR (Options)"], ["CarMdd", "CAR / MDD Booked"],
  ["CarMddLive", "CAR / MDD Live"], ["MaxDdPct", "Max DD % (least)"],
  ["RecoveryFactor", "Recovery Factor"], ["WinPct", "Win %"],
];

// Resolve [Leg N] placeholders → flat list of params keyed by `param` (global)
// or `param@leg` (per-leg).
function expandOptSchema(nLegs) {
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
function expandRange(min, max, step) {
  min = Number(min); max = Number(max); step = Number(step);
  if (isNaN(min) || isNaN(max)) return [];
  if (!(step > 0) || max < min) return isNaN(min) ? [] : [min];
  const n = Math.floor((max - min) / step + 1e-9) + 1;
  const out = [];
  for (let i = 0; i < n && i < 10000; i++) out.push(+(min + i * step).toFixed(6));
  return out;
}
// Number of values a ticked param contributes.
function optValueCount(item, cfg) {
  if (item.kind === "enum") return (cfg.values || []).length;
  return expandRange(cfg.min, cfg.max, cfg.step).length;
}

const optInput = { border: "1px solid var(--line)", borderRadius: 4, background: "var(--card-solid)", color: "var(--text)" };
function RangeNum({ label, value, onChange }) {
  return (
    <label style={{ flex: 1, fontSize: 10, color: "var(--muted)", display: "flex", flexDirection: "column", gap: 2 }}>{label}
      <input type="number" value={value} onChange={(e) => onChange(e.target.value)} style={{ width: "100%", padding: 4, fontSize: 12, ...optInput }} />
    </label>
  );
}
function EnumChips({ options, selected, onChange }) {
  const toggle = (o) => onChange(selected.includes(o) ? selected.filter((x) => x !== o) : [...selected, o]);
  return (
    <div style={{ display: "flex", flexWrap: "wrap", gap: 4 }}>
      {options.map((o) => (
        <button key={o} type="button" onClick={() => toggle(o)}
          style={{ padding: "2px 7px", borderRadius: 6, fontSize: 11, cursor: "pointer", border: "1px solid var(--violet)", background: selected.includes(o) ? "var(--violet)" : "transparent", color: selected.includes(o) ? "#fff" : "var(--violet)" }}>{o}</button>
      ))}
    </div>
  );
}
const OptSection = ({ title, children }) => (
  <div style={{ marginBottom: 14 }}>
    <div style={{ fontSize: 11, fontWeight: 700, textTransform: "uppercase", letterSpacing: "0.06em", color: "var(--muted)", marginBottom: 6 }}>{title}</div>
    {children}
  </div>
);
const OptStat = ({ label, value }) => (
  <div style={{ display: "flex", justifyContent: "space-between", fontSize: 12, padding: "3px 0" }}>
    <span style={{ color: "var(--muted)" }}>{label}</span><b style={{ fontFamily: "var(--mono)" }}>{value}</b>
  </div>
);
const RadioRow = ({ value, current, onChange, label, hint }) => (
  <label style={{ display: "flex", alignItems: "flex-start", gap: 8, cursor: "pointer", padding: "3px 0" }}>
    <input type="radio" checked={current === value} onChange={() => onChange(value)} style={{ marginTop: 3 }} />
    <span><div style={{ fontSize: 12, fontWeight: 600 }}>{label}</div><div style={{ fontSize: 10, color: "var(--muted)" }}>{hint}</div></span>
  </label>
);
function OptParamRow({ item, cfg, onToggle, set }) {
  const on = !!cfg.on;
  return (
    <div style={{ padding: "6px 0", borderBottom: "1px solid var(--line-soft)", opacity: on ? 1 : 0.6 }}>
      <label style={{ display: "flex", alignItems: "center", gap: 8, cursor: "pointer" }}>
        <input type="checkbox" checked={on} onChange={onToggle} />
        <span style={{ fontSize: 12, fontWeight: 500 }}>{item.label}</span>
        {item.unit && <span style={{ fontSize: 10, opacity: 0.5 }}>({item.unit})</span>}
        {on && <span style={{ marginLeft: "auto", fontSize: 10, color: "var(--violet)", fontFamily: "var(--mono)" }}>{optValueCount(item, cfg)} values</span>}
      </label>
      {on && item.kind === "range" && (
        <div style={{ display: "flex", gap: 6, marginTop: 6, marginLeft: 24 }}>
          <RangeNum label="min" value={cfg.min} onChange={(v) => set({ min: v })} />
          <RangeNum label="max" value={cfg.max} onChange={(v) => set({ max: v })} />
          <RangeNum label="step" value={cfg.step} onChange={(v) => set({ step: v })} />
        </div>
      )}
      {on && item.kind === "enum" && (
        <div style={{ marginTop: 6, marginLeft: 24 }}>
          <EnumChips options={item.values} selected={cfg.values || []} onChange={(arr) => set({ values: arr })} />
        </div>
      )}
    </div>
  );
}

function StrikeCriteria({ leg, u }) {
  return (
    <div className="row" style={{ alignItems: "center", gap: 8 }}>
      <select value={leg.criteria} onChange={(e) => u({ criteria: e.target.value })} style={{ width: 180 }}>
        {CRITERIA.map(([v, t]) => <option key={v} value={v}>{t}</option>)}
      </select>
      {leg.criteria === "strike_type" && (
        <select value={leg.strikeType} onChange={(e) => u({ strikeType: e.target.value })}>
          {STRIKE_TYPES.map((t) => <option key={t} value={t}>{t}</option>)}
        </select>
      )}
      {(leg.criteria === "closest_premium" || leg.criteria === "premium_gte" || leg.criteria === "premium_lte") && (
        <input type="number" value={leg.premium} onChange={(e) => u({ premium: e.target.value })} title="premium (pts)" />
      )}
      {leg.criteria === "premium_range" && (<>
        <input type="number" value={leg.lower} onChange={(e) => u({ lower: e.target.value })} title="lower" />
        <input type="number" value={leg.upper} onChange={(e) => u({ upper: e.target.value })} title="upper" />
      </>)}
      {leg.criteria === "straddle_width" && (<>
        <Seg value={String(leg.dir)} onChange={(v) => u({ dir: Number(v) })} options={[["1", "+"], ["-1", "−"]]} />
        <input type="number" step="0.1" value={leg.mult} onChange={(e) => u({ mult: e.target.value })} title="× straddle" />
      </>)}
      {leg.criteria === "pct_of_atm" && (<>
        <Seg value={String(leg.dir)} onChange={(v) => u({ dir: Number(v) })} options={[["1", "+"], ["-1", "−"]]} />
        <input type="number" step="0.5" value={leg.pct} onChange={(e) => u({ pct: e.target.value })} title="% of ATM" />
      </>)}
      {leg.criteria === "atm_straddle_prem_pct" && (
        <input type="number" value={leg.pct} onChange={(e) => u({ pct: e.target.value })} title="% of straddle" />
      )}
    </div>
  );
}

// AlgoTest-style leg builder: configure a draft leg, then "+ ADD LEG" appends it.
function LegBuilder({ draft, set, onAdd, count }) {
  const seg = draft.segment || "Options";
  const isOpt = seg === "Options";
  return (
    <div className="card leg-builder">
      <div className="lb-title"><span className="section-heading" style={{ margin: 0 }}>Leg Builder</span><span className="sub">{count}/12 legs</span></div>
      <div className="lb-row">
        <div className="fld"><span className="field-label">Select segments</span>
          <Seg value={seg} onChange={(v) => set({ segment: v })} options={[["Options", "Options"], ["Futures", "Futures"]]} />
        </div>
        <div className="fld"><span className="field-label">Total Lot</span><input type="number" min="1" value={draft.lots} onChange={(e) => set({ lots: e.target.value })} style={{ width: 66 }} /></div>
        <div className="fld"><span className="field-label">Position</span><Seg cls2="bs" value={draft.side} onChange={(v) => set({ side: v })} options={[["Buy", "BUY"], ["Sell", "SELL"]]} /></div>
        {isOpt && <div className="fld"><span className="field-label">Option Type</span><Seg value={draft.opt} onChange={(v) => set({ opt: v })} options={[["Ce", "Call"], ["Pe", "Put"]]} /></div>}
        <div className="fld"><span className="field-label">Expiry</span>
          <select value={draft.expiry} onChange={(e) => set({ expiry: e.target.value })}>{EXPIRIES.map(([v, t]) => <option key={v} value={v}>{t}</option>)}</select>
        </div>
      </div>
      <div className="lb-row">
        {isOpt ? (<>
          <div className="fld"><span className="field-label">Strike Criteria</span><StrikeCriteria leg={draft} u={set} /></div>
          <div className="fld"><span className="field-label">Strike Gap</span>
            <select value={draft.strikeGap} onChange={(e) => set({ strikeGap: Number(e.target.value) })} style={{ width: 90 }}>{STRIKE_GAPS.map(([v, t]) => <option key={v} value={v}>{t}</option>)}</select>
          </div>
        </>) : (<>
          <Toggle on={!!draft.ulHypo} set={(v) => set({ ulHypo: v })} label="Hypothetical (rollover cost)" />
          {draft.ulHypo && <div className="fld"><span className="field-label">Cost %/mo</span><input type="number" step="0.1" value={draft.ulCost} onChange={(e) => set({ ulCost: e.target.value })} style={{ width: 80 }} /></div>}
          <span className="sub">priced from {seg === "Futures" ? "index futures" : "NIFTYMIDCAP100"}</span>
        </>)}
        <button className="add lb-add" onClick={onAdd} disabled={count >= 12}><Plus size={15} /> ADD LEG</button>
      </div>
    </div>
  );
}

function LegCard({ leg, idx, set, remove }) {
  const u = (p) => set(idx, p);
  const seg = leg.segment || "Options";
  const isOpt = seg === "Options";
  return (
    <div className="leg-card">
      <div className="lc-head">
        <span className="leg-badge"><span className="n">{idx + 1}</span>{leg.side.toUpperCase()} {isOpt ? (leg.opt === "Ce" ? "CALL" : "PUT") : seg.toUpperCase()} · {leg.expiry}</span>
        <button className="rm" onClick={() => remove(idx)}><Trash2 size={14} /></button>
      </div>
      <div className="lc-body">
        <div className="lc-row">
          <Seg cls2="bs" value={leg.side} onChange={(v) => u({ side: v })} options={[["Buy", "BUY"], ["Sell", "SELL"]]} />
          <div className="fld"><span className="field-label">Lots</span><input type="number" min="1" value={leg.lots} onChange={(e) => u({ lots: e.target.value })} style={{ width: 60 }} /></div>
          {isOpt && <div className="fld"><span className="field-label">Option</span><Seg value={leg.opt} onChange={(v) => u({ opt: v })} options={[["Ce", "Call"], ["Pe", "Put"]]} /></div>}
          <div className="fld"><span className="field-label">Expiry</span>
            <select value={leg.expiry} onChange={(e) => u({ expiry: e.target.value })}>{EXPIRIES.map(([v, t]) => <option key={v} value={v}>{t}</option>)}</select>
          </div>
          {isOpt
            ? <div className="fld"><span className="field-label">Strike Criteria</span><StrikeCriteria leg={leg} u={u} /></div>
            : (<><Toggle on={!!leg.ulHypo} set={(v) => u({ ulHypo: v })} label="Hypothetical" />{leg.ulHypo && <div className="fld"><span className="field-label">Cost %/mo</span><input type="number" step="0.1" value={leg.ulCost} onChange={(e) => u({ ulCost: e.target.value })} style={{ width: 80 }} /></div>}<span className="sub">priced from {seg === "Futures" ? "index futures" : "NIFTYMIDCAP100"}</span></>)}
        </div>
        <div className="lc-adv">
          <div className="lc-advrow">
            <Toggle on={leg.tgtOn} set={(v) => u({ tgtOn: v })} label="Target Profit" />
            {leg.tgtOn && <span className="sub-inline"><Basis v={leg.tgtBasis} on={(x) => u({ tgtBasis: x })} ul /><input type="number" value={leg.tgtVal} onChange={(e) => u({ tgtVal: e.target.value })} /></span>}
            <Toggle on={leg.slOn} set={(v) => u({ slOn: v })} label="Stop Loss" />
            {leg.slOn && <span className="sub-inline"><Basis v={leg.slBasis} on={(x) => u({ slBasis: x })} ul /><input type="number" value={leg.slVal} onChange={(e) => u({ slVal: e.target.value })} /></span>}
            <Toggle on={leg.trOn} set={(v) => u({ trOn: v })} label="Trail SL" />
            {leg.trOn && <span className="sub-inline"><Basis v={leg.trBasis} on={(x) => u({ trBasis: x })} /><input type="number" value={leg.trTrigger} onChange={(e) => u({ trTrigger: e.target.value })} title="trigger" /><input type="number" value={leg.trTrail} onChange={(e) => u({ trTrail: e.target.value })} title="move" /></span>}
          </div>
          <div className="lc-advrow">
            <Toggle on={leg.slbOn} set={(v) => u({ slbOn: v })} label="SL + Buffer" />
            {leg.slbOn && <span className="sub-inline"><Basis v={leg.slbBasis} on={(x) => u({ slbBasis: x })} /><input type="number" value={leg.slbVal} onChange={(e) => u({ slbVal: e.target.value })} title="SL level" /><input type="number" step="0.1" value={leg.slbBuf} onChange={(e) => u({ slbBuf: e.target.value })} title="buffer %" /></span>}
            <Toggle on={leg.beOn} set={(v) => u({ beOn: v })} label="Breakeven" />
            {leg.beOn && <span className="sub-inline"><Basis v={leg.beBasis} on={(x) => u({ beBasis: x })} /><input type="number" value={leg.beVal} onChange={(e) => u({ beVal: e.target.value })} title="trigger" /></span>}
          </div>
          <div className="lc-advrow">
            <Toggle on={leg.reOn} set={(v) => u({ reOn: v })} label="Re-entry on SL" />
            {leg.reOn && <span className="sub-inline"><input type="number" min="1" value={leg.reSlCount} onChange={(e) => u({ reSlCount: e.target.value })} title="count" /><select value={leg.reMode} onChange={(e) => u({ reMode: e.target.value })}>{RE_MODES.map(([v, t]) => <option key={v} value={v}>{t}</option>)}</select><select value={leg.reFresh ? "1" : "0"} onChange={(e) => u({ reFresh: e.target.value === "1" })}><option value="1">fresh</option><option value="0">fixed</option></select></span>}
            <Toggle on={leg.reTgtOn} set={(v) => u({ reTgtOn: v })} label="Re-entry on Target" />
            {leg.reTgtOn && <span className="sub-inline"><input type="number" min="1" value={leg.reTgtCount} onChange={(e) => u({ reTgtCount: e.target.value })} title="count" /><select value={leg.reTgtMode} onChange={(e) => u({ reTgtMode: e.target.value })}>{RE_MODES.map(([v, t]) => <option key={v} value={v}>{t}</option>)}</select></span>}
          </div>
          {(leg.reMode === "Lazy" || leg.reTgtMode === "Lazy") && (
            <div className="lc-advrow">
              <span className="field-label">Lazy leg</span>
              <span className="sub-inline">
                <Seg value={leg.lazyOpt} onChange={(v) => u({ lazyOpt: v })} options={[["Ce", "Call"], ["Pe", "Put"]]} />
                <Seg cls2="bs" value={leg.lazySide} onChange={(v) => u({ lazySide: v })} options={[["Buy", "BUY"], ["Sell", "SELL"]]} />
                <select value={leg.lazyStrike} onChange={(e) => u({ lazyStrike: e.target.value })}>{STRIKE_TYPES.map((t) => <option key={t} value={t}>{t}</option>)}</select>
              </span>
            </div>
          )}
          <div className="lc-advrow">
            <div className="fld"><span className="field-label">Strike gap</span><select value={leg.strikeGap} onChange={(e) => u({ strikeGap: Number(e.target.value) })} style={{ width: 90 }}>{STRIKE_GAPS.map(([v, t]) => <option key={v} value={v}>{t}</option>)}</select></div>
            <Toggle on={leg.bufOn} set={(v) => u({ bufOn: v })} label="Strike Buffer %" />
            {leg.bufOn && <span className="sub-inline"><input type="number" step="0.1" value={leg.bufPct} onChange={(e) => u({ bufPct: e.target.value })} title="buffer %" /></span>}
          </div>
        </div>
      </div>
    </div>
  );
}

const DEFAULT = {
  symbol: "NIFTY", lotSize: 65, slippage: 0, fromDate: "2025-01-01", toDate: "2026-02-06",
  entryDte: 1, exitDte: 0, entryTime: "09:20", exitTime: "15:15",
  weekdays: [{ n: 1, label: "Mon", on: true }, { n: 2, label: "Tue", on: true }, { n: 3, label: "Wed", on: true }, { n: 4, label: "Thu", on: true }, { n: 5, label: "Fri", on: true }],
  ovSlOn: false, ovTgtOn: false, ovBasis: "PremiumPct", ovSlVal: 30, ovTgtVal: 50,
  mcOn: false, mcSymbol: "NIFTYMIDCAP100", mcMode: "hypothetical", mcPos: "Sell", mcCost: 1.0,
  optObjective: "TotalPnlPct", optMethod: "exhaustive", optSampleN: 200, optSeed: 42,
  optCfg: { entry_dte: { on: true, min: 1, max: 5, step: 1 } },
  saOn: false, saDir: "Both", saBasis: "Pct", saVal: 1, saReentry: false, saMaxRe: "unlimited",
  msaOn: false, msaDir: "Both", msaBasis: "Pct", msaVal: 1,
  rollOn: false, rollStrike: "Fresh",
  squareOff: "Partial",
  fixedDates: [],
  fixedRanges: [],
  draft: newLeg("Ce", "Sell"),
  legs: [newLeg("Ce", "Sell")],
};

export default function App() {
  const [s, setS] = useState(DEFAULT);
  const [res, setRes] = useState(null);
  const [overlay, setOverlay] = useState(null);
  const [err, setErr] = useState(null);
  const [busy, setBusy] = useState(false);
  const [combos, setCombos] = useState(null);
  const [optBusy, setOptBusy] = useState(false);
  const [optStatus, setOptStatus] = useState("");
  const [tab, setTab] = useState("trades"); // trades | combined | optimizer
  const [optOpen, setOptOpen] = useState(false);
  const [light, setLight] = useState(() => localStorage.getItem("ia-theme") === "light");

  useEffect(() => {
    document.body.classList.toggle("light", light);
    localStorage.setItem("ia-theme", light ? "light" : "dark");
  }, [light]);

  const u = (p) => setS((x) => ({ ...x, ...p }));
  // AlgoTest-style DTE range cap: weekly legs allow 0..4, monthly-only allows 0..24.
  // Most restrictive wins since entry/exit DTE are shared across all legs.
  const dteMax = s.legs.some((l) => l.expiry === "Weekly" || l.expiry === "NextWeekly") ? 4 : 24;
  const dteOptions = Array.from({ length: dteMax + 1 }, (_, i) => i);
  const clampDte = (v) => (v === "" ? "" : Math.max(0, Math.min(dteMax, Math.floor(+v) || 0)));
  // When expiry mix tightens the cap (monthly -> weekly), pull existing DTE values into range.
  useEffect(() => {
    setS((x) => {
      const e2 = clampDte(x.entryDte), x2 = clampDte(x.exitDte);
      return e2 === x.entryDte && x2 === x.exitDte ? x : { ...x, entryDte: e2, exitDte: x2 };
    });
  }, [dteMax]);
  const setLeg = (i, p) => setS((x) => ({ ...x, legs: x.legs.map((l, j) => (j === i ? { ...l, ...p } : l)) }));
  const addLeg = () => setS((x) => ({ ...x, legs: [...x.legs, newLeg()] }));
  const setDraft = (p) => setS((x) => ({ ...x, draft: { ...x.draft, ...p } }));
  const addDraftLeg = () => setS((x) => (x.legs.length >= 12 ? x : { ...x, legs: [...x.legs, { ...x.draft }] }));
  const rmLeg = (i) => setS((x) => ({ ...x, legs: x.legs.filter((_, j) => j !== i) }));
  const toggleDay = (n) => setS((x) => ({ ...x, weekdays: x.weekdays.map((d) => (d.n === n ? { ...d, on: !d.on } : d)) }));
  function onFixedCsv(e) {
    const f = e.target.files && e.target.files[0];
    if (!f) return;
    const r = new FileReader();
    r.onload = () => {
      // Parse line-by-line. A line with TWO dates = a patch (date range / segment):
      // take all trades inside, square off at patch end (FILTER END), no re-entry
      // after. A line with ONE date = a single fixed-entry day (allow-list).
      const norm = (t) => {
        let m = t.match(/^(\d{4})-(\d{2})-(\d{2})$/);
        if (m) return t;
        m = t.match(/^(\d{1,2})[/-](\d{1,2})[/-](\d{4})$/);
        if (m) return `${m[3]}-${m[2].padStart(2, "0")}-${m[1].padStart(2, "0")}`;
        return null;
      };
      const singles = new Set();
      const ranges = [];
      String(r.result).split(/[\r\n]+/).forEach((line) => {
        const ds = line.split(/[,;\t ]+/).map((x) => norm(x.trim())).filter(Boolean);
        if (ds.length >= 2) {
          const sorted = [...ds].sort();
          ranges.push([sorted[0], sorted[sorted.length - 1]]);
        } else if (ds.length === 1) {
          singles.add(ds[0]);
        }
      });
      setS((x) => ({ ...x, fixedDates: [...singles].sort(), fixedRanges: ranges }));
    };
    r.readAsText(f);
  }

  async function run() {
    // With Re-entry Rollover ON, exit DTE is measured against the NEXT expiry, so
    // entry DTE ≤ exit DTE (incl. 0/0) is valid. Otherwise entry must precede exit.
    if (!s.rollOn && +s.entryDte <= +s.exitDte) {
      setErr(`Invalid DTE: Entry days before expiry (${s.entryDte}) must be greater than exit days (${s.exitDte}). Lower DTE is a later calendar date, so entry would fall after exit. (Turn on Re-entry Rollover to roll into the next expiry.)`);
      return;
    }
    setBusy(true); setErr(null); setRes(null); setOverlay(null);
    try {
      const body = { strategy: buildStrategy(s), from: s.fromDate, to: s.toDate };
      if (s.mcOn) body.midcap = { symbol: s.mcSymbol, mode: s.mcMode, position: s.mcPos, cost: Number(s.mcCost), spot_adjust: s.msaOn ? { dir: s.msaDir, basis: s.msaBasis, value: Number(s.msaVal) } : null };
      const r = await fetch("/backtest", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
      if (!r.ok) throw new Error(await r.text());
      const data = await r.json();
      setRes(data); setOverlay(data.overlay || null); setTab("trades");
    } catch (e) { setErr(String(e.message || e)); }
    setBusy(false);
  }

  async function exportXlsx() {
    try {
      const body = { strategy: buildStrategy(s), from: s.fromDate, to: s.toDate };
      if (s.mcOn) body.midcap = { symbol: s.mcSymbol, mode: s.mcMode, position: s.mcPos, cost: Number(s.mcCost), spot_adjust: s.msaOn ? { dir: s.msaDir, basis: s.msaBasis, value: Number(s.msaVal) } : null };
      const r = await fetch("/backtest/xlsx", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
      if (!r.ok) throw new Error(await r.text());
      const blob = await r.blob();
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url; a.download = `${s.symbol}-backtest.xlsx`; a.click();
      URL.revokeObjectURL(url);
    } catch (e) { setErr(String(e.message || e)); }
  }

  // Optimizer per-parameter config, keyed by the schema item's `key`.
  const optItems = expandOptSchema(s.legs.length);
  const optGroups = (() => {
    const out = [], m = {};
    for (const it of optItems) {
      if (!m[it.group]) { m[it.group] = []; out.push([it.group, m[it.group]]); }
      m[it.group].push(it);
    }
    return out;
  })();
  const optDefault = (item) => (item.kind === "enum"
    ? { on: false, values: [] }
    : { on: false, min: item.min, max: item.max, step: item.step });
  const optCfgOf = (item) => ({ ...optDefault(item), ...(s.optCfg[item.key] || {}) });
  const optToggle = (item) => {
    const cur = s.optCfg[item.key];
    const next = { ...optDefault(item), ...cur, on: !(cur?.on) };
    u({ optCfg: { ...s.optCfg, [item.key]: next } });
  };
  const optSetItem = (item, patch) => {
    const cur = { ...optDefault(item), ...(s.optCfg[item.key] || {}) };
    u({ optCfg: { ...s.optCfg, [item.key]: { ...cur, ...patch } } });
  };

  // Collect the enabled axes into the backend `axes` list.
  function optAxes() {
    const axes = [];
    for (const item of optItems) {
      const c = s.optCfg[item.key];
      if (!c?.on) continue;
      if (item.kind === "enum") {
        if (c.values?.length) axes.push({ param: item.param, ...(item.leg != null ? { leg: item.leg } : {}), strs: c.values });
      } else {
        const nums = expandRange(c.min, c.max, c.step);
        if (nums.length) axes.push({ param: item.param, ...(item.leg != null ? { leg: item.leg } : {}), nums });
      }
    }
    return axes;
  }
  function optGridCount(axes) {
    return axes.reduce((n, a) => n * (a.nums ? a.nums.length : a.strs.length), 1);
  }

  function buildOptimSpec() {
    const axes = optAxes();
    const method = s.optMethod === "exhaustive"
      ? { kind: "exhaustive" }
      : { kind: s.optMethod, sample_n: Number(s.optSampleN) || 100, seed: Number(s.optSeed) || 0 };
    const spec = { base: buildStrategy(s), from: s.fromDate, to: s.toDate, axes, method, objective: s.optObjective };
    if (s.mcOn) spec.midcap = { symbol: s.mcSymbol, legs: [{ mode: s.mcMode === "hypothetical" ? "Hypothetical" : "Spot", position: s.mcPos, cost_pct_per_month: Number(s.mcCost) }] };
    return spec;
  }

  async function runOptimize() {
    setOptBusy(true); setErr(null); setCombos(null); setOptStatus("submitting…");
    try {
      const r = await fetch("/optimize", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ spec: buildOptimSpec() }) });
      if (!r.ok) throw new Error(await r.text());
      const { job_id } = await r.json();
      setOptStatus("queued: " + job_id);
      for (let i = 0; i < 1200; i++) {
        await sleep(1000);
        const j = await (await fetch("/jobs/" + job_id)).json();
        setOptStatus(j.status);
        if (j.status === "done") { setCombos(j.result.combos); setTab("optimizer"); setOptOpen(false); break; }
        if (j.status === "failed") throw new Error(j.error || "job failed");
      }
    } catch (e) { setErr(String(e.message || e)); }
    setOptBusy(false);
  }

  async function downloadOptimZip() {
    setOptBusy(true); setErr(null); setOptStatus("building ZIP (per-combo tradesheets)…");
    try {
      const r = await fetch("/optimize/zip", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ spec: buildOptimSpec() }) });
      if (!r.ok) throw new Error(await r.text());
      const blob = await r.blob();
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url; a.download = `${s.symbol}-optimizer.zip`; a.click();
      URL.revokeObjectURL(url);
      setOptStatus("ZIP downloaded");
    } catch (e) { setErr(String(e.message || e)); }
    setOptBusy(false);
  }

  const sm = res?.summary;
  const equity = res ? res.trades.map((t) => ({ x: t.entry, cum: t.cumulative })) : [];
  const ddData = res ? res.trades.map((t) => ({ x: t.entry, dd: t.dd_pct })) : [];
  const monthly = useMemo(() => {
    if (!res) return null;
    const m = {};
    res.trades.forEach((t) => { const [y, mo] = t.entry.split("-"); (m[y] = m[y] || Array(12).fill(0))[+mo - 1] += t.pnl_pct; });
    return m;
  }, [res]);

  return (
    <>
      <div className="hdr">
        <span className="brand"><span className="dot" /> Intraday <b>Algo</b></span>
        <span className="sub">1-minute backtester · optimizer · weekly/monthly DTE + time</span>
        <div className="right">
          <button className="icon-btn" onClick={() => setLight((v) => !v)}>{light ? <Moon size={14} /> : <Sun size={14} />}{light ? "Dark" : "Light"}</button>
        </div>
      </div>

      <div className="strip">
        {INDEXES.map((x) => <button key={x} className={"sym " + (s.symbol === x ? "on" : "")} onClick={() => u({ symbol: x })}>{x}</button>)}
      </div>

      <div className="grid">
        {/* LEFT: configuration */}
        <div>
          <div className="card">
            <div className="section-heading">Configuration</div>
            <div className="row">
              <div className="fld"><span className="field-label">Lot size</span><input type="number" value={s.lotSize} onChange={(e) => u({ lotSize: e.target.value })} /></div>
              <div className="fld"><span className="field-label">Slippage %</span><input type="number" step="0.1" value={s.slippage} onChange={(e) => u({ slippage: e.target.value })} /></div>
              <div className="fld"><span className="field-label">From</span><input value={s.fromDate} onChange={(e) => u({ fromDate: e.target.value })} style={{ width: 110 }} /></div>
              <div className="fld"><span className="field-label">To</span><input value={s.toDate} onChange={(e) => u({ toDate: e.target.value })} style={{ width: 110 }} /></div>
            </div>
            <div className="row" style={{ marginTop: 12 }}>
              <div className="fld"><span className="field-label">Entry: days before expiry</span><select value={s.entryDte} onChange={(e) => u({ entryDte: +e.target.value })} title={`0–${dteMax} (${dteMax === 4 ? "weekly" : "monthly"})`}>{dteOptions.map((d) => <option key={d} value={d}>{d}</option>)}</select></div>
              <div className="fld"><span className="field-label"><Clock size={11} /> Entry Time (entry day)</span><input type="time" value={s.entryTime} onChange={(e) => u({ entryTime: e.target.value })} /></div>
              <div className="fld"><span className="field-label">Exit: days before expiry</span><select value={s.exitDte} onChange={(e) => u({ exitDte: +e.target.value })} title={`0–${dteMax} (${dteMax === 4 ? "weekly" : "monthly"})`}>{dteOptions.map((d) => <option key={d} value={d}>{d}</option>)}</select></div>
              <div className="fld"><span className="field-label"><Clock size={11} /> Square-off Time (exit day)</span><input type="time" value={s.exitTime} onChange={(e) => u({ exitTime: e.target.value })} /></div>
            </div>
            <div className="row" style={{ marginTop: 12 }}>
              <div className="fld"><span className="field-label">Fixed entry — CSV of dates</span>
                <input type="file" accept=".csv,.txt" onChange={onFixedCsv} style={{ padding: "6px" }} />
              </div>
              {(s.fixedDates.length > 0 || s.fixedRanges.length > 0) && (
                <div className="fld"><span className="field-label">Loaded</span>
                  <span className="sub">
                    {s.fixedRanges.length > 0 && `${s.fixedRanges.length} patch${s.fixedRanges.length > 1 ? "es" : ""}`}
                    {s.fixedRanges.length > 0 && s.fixedDates.length > 0 && " · "}
                    {s.fixedDates.length > 0 && `${s.fixedDates.length} dates`}
                    {" · "}<a style={{ cursor: "pointer", color: "var(--violet)" }} onClick={() => u({ fixedDates: [], fixedRanges: [] })}>clear</a>
                  </span>
                </div>
              )}
            </div>
          </div>

          <div className="card">
            <div className="section-heading">Overall Settings</div>
            <div className="lc-advrow">
              <Toggle on={s.ovSlOn} set={(v) => u({ ovSlOn: v })} label="Overall Stop Loss" />
              {s.ovSlOn && <span className="sub-inline"><input type="number" value={s.ovSlVal} onChange={(e) => u({ ovSlVal: e.target.value })} /></span>}
              <Toggle on={s.ovTgtOn} set={(v) => u({ ovTgtOn: v })} label="Overall Target" />
              {s.ovTgtOn && <span className="sub-inline"><input type="number" value={s.ovTgtVal} onChange={(e) => u({ ovTgtVal: e.target.value })} /></span>}
            </div>
            {(s.ovSlOn || s.ovTgtOn) && (
              <div style={{ marginTop: 10 }}>
                <select value={s.ovBasis} onChange={(e) => u({ ovBasis: e.target.value })}>
                  <option value="PremiumPct">% of Premium</option><option value="Points">Points (Max Loss / Profit)</option>
                  <option value="UnderlyingPts">Underlying pts</option><option value="UnderlyingPct">Underlying %</option>
                </select>
              </div>
            )}
            <div className="lc-advrow" style={{ marginTop: 12 }}>
              <span className="field-label">Square-off on leg SL/Target</span>
              <Seg value={s.squareOff} onChange={(v) => u({ squareOff: v })} options={[["Partial", "Partial"], ["Complete", "Complete"]]} />
            </div>
          </div>

          <div className="card">
            <div className="section-heading">Adjustments & Rollover</div>
            <div className="lc-advrow">
              <Toggle on={s.saOn} set={(v) => u({ saOn: v })} label="Spot Adjustment" />
              {s.saOn && (<span className="sub-inline">
                <Seg value={s.saDir} onChange={(v) => u({ saDir: v })} options={[["Rise", "Rise"], ["Fall", "Fall"], ["Both", "Both"]]} />
                <input type="number" step="0.1" value={s.saVal} onChange={(e) => u({ saVal: e.target.value })} />
                <Basis v={s.saBasis} on={(x) => u({ saBasis: x })} />
                <Toggle on={s.saReentry} set={(v) => u({ saReentry: v })} label="re-enter" />
              {s.saReentry && (<>
                <span className="sub">max</span>
                <select value={s.saMaxRe} onChange={(e) => u({ saMaxRe: e.target.value })}>
                  <option value="unlimited">Unlimited</option>
                  <option value="1">1</option><option value="2">2</option>
                  <option value="3">3</option><option value="4">4</option><option value="5">5</option>
                </select>
              </>)}
              </span>)}
            </div>
            {s.mcOn && (
              <div className="lc-advrow" style={{ marginTop: 8 }}>
                <Toggle on={s.msaOn} set={(v) => u({ msaOn: v })} label="Midcap Spot Adjustment" />
                {s.msaOn && (<span className="sub-inline">
                  <span className="sub">on midcap index</span>
                  <Seg value={s.msaDir} onChange={(v) => u({ msaDir: v })} options={[["Rise", "Rise"], ["Fall", "Fall"], ["Both", "Both"]]} />
                  <input type="number" step="0.1" value={s.msaVal} onChange={(e) => u({ msaVal: e.target.value })} />
                  <Basis v={s.msaBasis} on={(x) => u({ msaBasis: x })} />
                </span>)}
              </div>
            )}
            <div className="lc-advrow" style={{ marginTop: 8 }}>
              <Toggle on={s.rollOn} set={(v) => u({ rollOn: v })} label="Re-entry Rollover" />
              {s.rollOn && (<span className="sub-inline">
                <span className="sub">roll to next expiry · strike</span>
                <Seg value={s.rollStrike} onChange={(v) => u({ rollStrike: v })} options={[["Fresh", "Fresh"], ["Fixed", "Fixed"]]} />
              </span>)}
            </div>
          </div>

          <div className="card">
            <div className="section-heading">NIFTY + Midcap Overlay</div>
            <div className="lc-advrow">
              <Toggle on={s.mcOn} set={(v) => u({ mcOn: v })} label="Enable overlay" />
              {s.mcOn && (<span className="sub-inline" style={{ alignItems: "flex-end" }}>
                <div className="fld"><span className="field-label">Mode</span>
                  <Seg value={s.mcMode} onChange={(v) => u({ mcMode: v })} options={[["spot", "Spot"], ["hypothetical", "Hypothetical"]]} />
                </div>
                <div className="fld"><span className="field-label">Position</span>
                  <Seg value={s.mcPos} onChange={(v) => u({ mcPos: v })} options={[["Sell", "SELL"], ["Buy", "BUY"]]} />
                </div>
                {s.mcMode === "hypothetical" && (
                  <div className="fld"><span className="field-label">Cost %/mo</span>
                    <input type="number" step="0.1" value={s.mcCost} onChange={(e) => u({ mcCost: e.target.value })} style={{ width: 90 }} />
                  </div>
                )}
              </span>)}
            </div>
          </div>
        </div>

        {/* RIGHT: leg builder + legs */}
        <div>
          <LegBuilder draft={s.draft} set={setDraft} onAdd={addDraftLeg} count={s.legs.length} />
          <div className="legs-head">
            <h3>Legs ({s.legs.length}/12)</h3>
            {s.legs.length === 0 && <span className="sub">Configure a leg above and press <b>Add Leg</b></span>}
          </div>
          {s.legs.map((l, i) => <LegCard key={i} leg={l} idx={i} set={setLeg} remove={rmLeg} />)}
        </div>
      </div>

      <div className="runbar">
        <button className="run-btn" onClick={run} disabled={busy || !s.legs.length}><Play size={15} /> {busy ? "Running…" : "Run Backtest"}</button>
        <button className="opt-open" onClick={() => setOptOpen(true)}><Sliders size={15} /> Optimize</button>
        {err && <span className="err">{err}</span>}
      </div>

      {optOpen && (
        <div className="modal-bg" onClick={() => setOptOpen(false)}>
          <div onClick={(e) => e.stopPropagation()} style={{ width: "min(980px, 96vw)", maxHeight: "92vh", background: "var(--card-solid)", color: "var(--text)", borderRadius: 12, boxShadow: "0 24px 80px rgba(0,0,0,0.45)", display: "flex", flexDirection: "column", overflow: "hidden", border: "1px solid var(--line)" }}>
            {/* Header */}
            <div style={{ padding: "14px 20px", borderBottom: "1px solid var(--line)", display: "flex", alignItems: "center", justifyContent: "space-between", background: "var(--bg2)" }}>
              <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                <Sliders size={18} color="var(--violet)" />
                <h3 style={{ fontSize: 16, fontWeight: 600, margin: 0 }}>Optimize Strategy</h3>
                <span style={{ fontFamily: "var(--mono)", fontSize: 10, color: "var(--muted)", marginLeft: 6 }}>AlgoTest-style parameter sweep</span>
              </div>
              <button className="rm" onClick={() => setOptOpen(false)}><X size={18} /></button>
            </div>
            {/* Body — two panes */}
            <div style={{ display: "flex", minHeight: 0, flex: 1 }}>
              {/* Left: parameter picker */}
              <div style={{ width: "54%", borderRight: "1px solid var(--line)", overflowY: "auto", padding: 16 }}>
                <div style={{ fontSize: 12, color: "var(--muted)", marginBottom: 10 }}>
                  Tick parameters to include in the sweep. Per-leg rows follow your strategy's legs; your typed values are kept when unchecked.
                </div>
                {optGroups.map(([g, items]) => (
                  <div key={g} style={{ marginBottom: 18 }}>
                    <div style={{ fontSize: 11, fontWeight: 700, textTransform: "uppercase", letterSpacing: "0.06em", color: "var(--muted)", marginBottom: 6 }}>{g}</div>
                    {items.map((item) => (
                      <OptParamRow key={item.key} item={item} cfg={optCfgOf(item)} onToggle={() => optToggle(item)} set={(p) => optSetItem(item, p)} />
                    ))}
                  </div>
                ))}
              </div>
              {/* Right: configuration */}
              <div style={{ flex: 1, padding: 16, display: "flex", flexDirection: "column", overflowY: "auto" }}>
                <OptSection title="Search Method">
                  <RadioRow value="exhaustive" current={s.optMethod} onChange={(v) => u({ optMethod: v })} label="Exhaustive grid" hint="Try every combination. Best for ≤ 100k combos." />
                  <RadioRow value="random" current={s.optMethod} onChange={(v) => u({ optMethod: v })} label="Random sampling" hint="Uniformly sample N from the grid. Seeded → reproducible." />
                  <RadioRow value="smart" current={s.optMethod} onChange={(v) => u({ optMethod: v })} label="Smart (guided)" hint="Seeded guided sample — pragmatic stand-in for CMA-ES." />
                  {s.optMethod !== "exhaustive" && (
                    <div style={{ marginTop: 8, display: "flex", gap: 8, alignItems: "center" }}>
                      <label style={{ fontSize: 11 }}>Sample N</label>
                      <input type="number" min={1} value={s.optSampleN} onChange={(e) => u({ optSampleN: e.target.value })} style={{ width: 80, padding: 4, fontSize: 12, ...optInput }} />
                      <label style={{ fontSize: 11, marginLeft: 8 }}>Seed</label>
                      <input type="number" value={s.optSeed} onChange={(e) => u({ optSeed: e.target.value })} style={{ width: 80, padding: 4, fontSize: 12, ...optInput }} />
                    </div>
                  )}
                </OptSection>

                <OptSection title="Ranking Objective">
                  <select value={s.optObjective} onChange={(e) => u({ optObjective: e.target.value })} style={{ width: "100%", padding: 6, fontSize: 12, ...optInput }}>
                    {OPT_OBJECTIVES.map(([v, t]) => <option key={v} value={v}>{t}</option>)}
                  </select>
                </OptSection>

                <OptSection title="Plan">
                  {(() => {
                    const axes = optAxes();
                    const grid = optGridCount(axes);
                    const planned = s.optMethod === "exhaustive" ? grid : Math.min(grid, Number(s.optSampleN) || 0);
                    const est = Math.round(planned * 0.2);
                    return (<>
                      <OptStat label="Selected params" value={axes.length} />
                      <OptStat label="Grid size" value={grid.toLocaleString()} />
                      <OptStat label="Planned runs" value={planned.toLocaleString()} />
                      <OptStat label="Est. runtime" value={est < 60 ? `${est}s` : `${Math.round(est / 60)} min`} />
                    </>);
                  })()}
                </OptSection>

                <div style={{ marginTop: "auto" }} />
                {optStatus && <div style={{ fontSize: 11, color: "var(--muted)", marginBottom: 8 }}>{optStatus}</div>}
                <div style={{ display: "flex", gap: 10 }}>
                  <button className="opt-open" onClick={downloadOptimZip} disabled={optBusy} style={{ flex: 1, justifyContent: "center" }}><Download size={15} /> Download ZIP</button>
                  <button className="run-btn" onClick={runOptimize} disabled={optBusy} style={{ flex: 1, justifyContent: "center" }}><Play size={15} /> {optBusy ? "Optimizing…" : "Launch Optimization"}</button>
                </div>
              </div>
            </div>
          </div>
        </div>
      )}

      {(sm || combos) && (
        <div className="results">
          <div className="results-head">
            <div className="rtabs">
              {sm && <button className={tab === "trades" ? "on" : ""} onClick={() => setTab("trades")}>Tradesheet</button>}
              {overlay && <button className={tab === "combined" ? "on" : ""} onClick={() => setTab("combined")}>Combined · Midcap</button>}
              {combos && <button className={tab === "optimizer" ? "on" : ""} onClick={() => setTab("optimizer")}>Optimizer · {combos.length}</button>}
            </div>
            {sm && tab !== "optimizer" && <button className="add" onClick={exportXlsx}><Download size={14} /> Export Excel</button>}
            {combos && tab === "optimizer" && <button className="add" onClick={downloadOptimZip} disabled={optBusy}><Download size={14} /> Download ZIP</button>}
          </div>
          {sm && tab !== "optimizer" && (<>
          <div className="kpis">
            <Tile k="Total P&L (pts)" v={num(sm.total_pnl)} c={cls(sm.total_pnl)} />
            <Tile k="NAV %" v={num(sm.total_pnl_pct) + "%"} c={cls(sm.total_pnl_pct)} />
            <Tile k="Trades" v={sm.trades} />
            <Tile k="Win Rate" v={num(sm.win_pct, 1) + "%"} c={sm.win_pct >= 50 ? "pos" : "neg"} />
            <Tile k="Max DD" v={num(sm.max_dd_pct) + "%"} c="neg" />
            <Tile k="CAGR" v={num(sm.cagr) + "%"} c={cls(sm.cagr)} />
            <Tile k="Avg Win" v={num(sm.avg_win_pct) + "%"} c="pos" />
            <Tile k="Avg Loss" v={num(sm.avg_loss_pct) + "%"} c="neg" />
            <Tile k="Expectancy" v={num(sm.expectancy) + "%"} c={cls(sm.expectancy)} />
            <Tile k="Profit Factor" v={num(sm.profit_factor)} />
            <Tile k="Reward:Risk" v={num(sm.reward_to_risk)} />
            <Tile k="CAR/MDD" v={num(sm.car_mdd)} />
            <Tile k="Live DD" v={num(sm.live_dd_max) + "%"} c="neg" />
            <Tile k="Win Streak" v={sm.max_win_streak} c="pos" />
            <Tile k="Loss Streak" v={sm.max_loss_streak} c="neg" />
          </div>

          <div className="chart-panel">
            <h4>Equity Curve (NAV)</h4>
            <ResponsiveContainer width="100%" height={240}>
              <AreaChart data={equity} margin={{ left: 6, right: 6, top: 6 }}>
                <defs><linearGradient id="eq" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stopColor="#2563eb" stopOpacity={0.5} /><stop offset="100%" stopColor="#2563eb" stopOpacity={0} /></linearGradient></defs>
                <XAxis dataKey="x" hide /><YAxis width={48} tick={{ fontSize: 10, fill: "#8099b8" }} domain={["auto", "auto"]} />
                <Tooltip contentStyle={{ fontSize: 12 }} /><ReferenceLine y={100} stroke="#8099b8" strokeDasharray="3 3" />
                <Area type="monotone" dataKey="cum" stroke="#2563eb" fill="url(#eq)" strokeWidth={2} />
              </AreaChart>
            </ResponsiveContainer>
          </div>

          <div className="chart-panel">
            <h4>Drawdown %</h4>
            <ResponsiveContainer width="100%" height={170}>
              <AreaChart data={ddData} margin={{ left: 6, right: 6, top: 6 }}>
                <defs><linearGradient id="dd" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stopColor="#e11d48" stopOpacity={0.4} /><stop offset="100%" stopColor="#e11d48" stopOpacity={0} /></linearGradient></defs>
                <XAxis dataKey="x" hide /><YAxis width={48} tick={{ fontSize: 10, fill: "#8099b8" }} />
                <Tooltip contentStyle={{ fontSize: 12 }} />
                <Area type="monotone" dataKey="dd" stroke="#e11d48" fill="url(#dd)" strokeWidth={2} />
              </AreaChart>
            </ResponsiveContainer>
          </div>

          {monthly && (
            <div className="chart-panel">
              <h4>Monthly Returns (NAV %)</h4>
              <div style={{ overflowX: "auto" }}>
                <table>
                  <thead><tr><th>Year</th>{MONTHS.map((m) => <th key={m}>{m}</th>)}<th>Total</th></tr></thead>
                  <tbody>
                    {Object.keys(monthly).sort().map((y) => {
                      const row = monthly[y];
                      const tot = row.reduce((a, b) => a + b, 0);
                      return (
                        <tr key={y}>
                          <td>{y}</td>
                          {row.map((v, i) => <td key={i} className={v ? cls(v) : ""}>{v ? num(v) : "·"}</td>)}
                          <td className={cls(tot)}><b>{num(tot)}</b></td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </div>
          )}

          </>)}

          <div className="tbl-wrap">
            {tab === "trades" && (
              <table className="tradesheet">
                <thead><tr>
                  <th>#</th><th>Entry Date</th><th>Entry Time</th><th>Exit Date</th><th>Exit Time</th>
                  <th>Expiry</th><th>Type</th><th>Strike</th><th>B/S</th><th>Qty</th>
                  <th>Entry</th><th>Exit</th><th>MAE %</th><th>MFE %</th><th>Reason</th>
                  <th>P&L %</th><th>Net P&L (pts)</th><th>Cumulative</th><th>% DD</th><th>Live DD</th>
                </tr></thead>
                <tbody>{res.trades.map((t, ti) => {
                  const legs = t.legs && t.legs.length ? t.legs : [{}];
                  const seg = t.segment || 0;
                  return legs.map((lg, li) => (
                    <tr key={t.trade_id + "." + seg + "-" + li} className={(li === 0 ? "trade-top " : "leg-sub ") + (ti % 2 ? "band" : "")}>
                      <td>{li === 0 ? t.trade_id : ""}</td>
                      <td>{li === 0 ? t.entry : ""}</td>
                      <td>{li === 0 ? t.entry_time : ""}</td>
                      <td>{li === 0 ? t.exit : ""}</td>
                      <td>{li === 0 ? t.exit_time : ""}</td>
                      <td className="dim">{lg.expiry || ""}</td>
                      <td><span className={"opt-tag " + (lg.type === "PE" ? "pe" : "ce")}>{lg.type || ""}</span></td>
                      <td>{lg.strike != null ? num(lg.strike, 0) : ""}</td>
                      <td><span className={"bs-tag " + (lg.side === "BUY" ? "buy" : "sell")}>{lg.side === "BUY" ? "B" : lg.side === "SELL" ? "S" : ""}</span></td>
                      <td>{lg.qty ?? ""}</td>
                      <td>{lg.entry_price != null ? num(lg.entry_price) : ""}</td>
                      <td>{lg.exit_price != null ? num(lg.exit_price) : ""}</td>
                      <td className="neg">{lg.mae != null ? num(lg.mae) + "%" : ""}</td>
                      <td className="pos">{lg.mfe != null ? num(lg.mfe) + "%" : ""}</td>
                      <td className="dim">{lg.reason || ""}</td>
                      <td className={cls(t.pnl_pct)}>{li === 0 ? num(t.pnl_pct) + "%" : ""}</td>
                      <td className={cls(t.net_pnl)}>{li === 0 ? num(t.net_pnl) : ""}</td>
                      <td>{li === 0 ? num(t.cumulative) : ""}</td>
                      <td className="neg">{li === 0 ? num(t.dd_pct) + "%" : ""}</td>
                      <td className="neg">{li === 0 ? num(t.live_dd) + "%" : ""}</td>
                    </tr>
                  ));
                })}</tbody>
              </table>
            )}
            {tab === "combined" && overlay && (
              <table className="tradesheet">
                <thead><tr>
                  <th>#</th><th>Entry</th><th>Exit</th><th>NIFTY %</th>
                  <th>Mid Entry</th><th>Mid Exit</th><th>Days</th><th>Roll %</th>
                  <th>Midcap %</th><th>Mid MAE</th><th>Mid MFE</th>
                  <th>Combined %</th><th>Final MAE</th><th>Cumulative</th><th>Peak</th>
                  <th>% DD</th><th>Lowest NAV</th><th>Live DD</th>
                </tr></thead>
                <tbody>{overlay.trades.map((c, i) => (
                  <tr key={i}>
                    <td>{c.trade_id ?? i + 1}</td><td>{c.entry}</td><td>{c.exit}</td>
                    <td className={cls(c.nifty_pnl_pct)}>{num(c.nifty_pnl_pct)}%</td>
                    <td>{num(c.midcap_entry_spot, 0)}</td><td>{num(c.midcap_exit_spot, 0)}</td>
                    <td>{c.midcap_no_of_days}</td><td>{num(c.midcap_rollover_pct)}</td>
                    <td className={cls(c.midcap_leg_pnl_pct)}>{num(c.midcap_leg_pnl_pct)}%</td>
                    <td className="neg">{num(c.midcap_mae)}%</td><td className="pos">{num(c.midcap_mfe)}%</td>
                    <td className={cls(c.combined_net_pct)}>{num(c.combined_net_pct)}%</td>
                    <td className="neg">{num(c.combined_final_mae)}%</td>
                    <td>{num(c.combined_cumulative)}</td><td>{num(c.combined_peak)}</td>
                    <td className="neg">{num(c.combined_dd_pct)}%</td>
                    <td>{num(c.combined_lowest_nav)}</td>
                    <td className="neg">{num(c.combined_live_dd)}%</td>
                  </tr>
                ))}</tbody>
              </table>
            )}
            {tab === "optimizer" && combos && (
              <table>
                <thead><tr><th>#</th><th>Combo</th><th>Trades</th><th>Total P&L %</th><th>Win %</th><th>Max DD %</th><th>CAGR %</th><th>CAR/MDD</th><th>CAR/MDD Live</th><th>Live DD %</th><th>Recovery</th></tr></thead>
                <tbody>{combos.map((c, i) => (
                  <tr key={i}><td>{i + 1}</td><td>{c.combo}</td><td>{c.trades}</td><td className={cls(c.total_pnl_pct)}>{num(c.total_pnl_pct)}%</td><td>{num(c.win_pct)}%</td><td className="neg">{num(c.max_dd_pct)}%</td><td className={cls(c.cagr)}>{num(c.cagr)}%</td><td>{num(c.car_mdd)}</td><td>{num(c.car_mdd_live)}</td><td className="neg">{num(c.live_dd_max)}%</td><td>{num(c.recovery_factor)}</td></tr>
                ))}</tbody>
              </table>
            )}
          </div>
        </div>
      )}
    </>
  );
}

const Tile = ({ k, v, c }) => (<div className="stat-tile"><div className="k">{k}</div><div className={"v " + (c || "")}>{v}</div></div>);
