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
  side, lots: 1, opt, expiry: "Weekly",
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

function LegCard({ leg, idx, set, remove }) {
  const u = (p) => set(idx, p);
  return (
    <div className="leg-card">
      <div className="lc-head">
        <span className="leg-badge"><span className="n">{idx + 1}</span>{leg.side.toUpperCase()} {leg.opt === "Ce" ? "CALL" : "PUT"} · {leg.expiry}</span>
        <button className="rm" onClick={() => remove(idx)}><Trash2 size={14} /></button>
      </div>
      <div className="lc-body">
        <div className="lc-row">
          <Seg cls2="bs" value={leg.side} onChange={(v) => u({ side: v })} options={[["Buy", "BUY"], ["Sell", "SELL"]]} />
          <div className="fld"><span className="field-label">Lots</span><input type="number" min="1" value={leg.lots} onChange={(e) => u({ lots: e.target.value })} style={{ width: 60 }} /></div>
          <div className="fld"><span className="field-label">Option</span><Seg value={leg.opt} onChange={(v) => u({ opt: v })} options={[["Ce", "Call"], ["Pe", "Put"]]} /></div>
          <div className="fld"><span className="field-label">Expiry</span>
            <select value={leg.expiry} onChange={(e) => u({ expiry: e.target.value })}>{EXPIRIES.map(([v, t]) => <option key={v} value={v}>{t}</option>)}</select>
          </div>
          <div className="fld"><span className="field-label">Strike Criteria</span><StrikeCriteria leg={leg} u={u} /></div>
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
  optEntryDte: "1,2", optExitDte: "", optSlPct: "25,50", optTargetPct: "", optObjective: "TotalPnlPct",
  saOn: false, saDir: "Both", saBasis: "Pct", saVal: 1, saReentry: false, saMaxRe: "unlimited",
  msaOn: false, msaDir: "Both", msaBasis: "Pct", msaVal: 1,
  rollOn: false, rollStrike: "Fresh",
  squareOff: "Partial",
  fixedDates: [],
  fixedRanges: [],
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

  function buildOptimSpec() {
    const spec = {
      base: buildStrategy(s), from: s.fromDate, to: s.toDate,
      entry_dte: parseNums(s.optEntryDte), exit_dte: parseNums(s.optExitDte),
      sl_pct: parseNums(s.optSlPct), target_pct: parseNums(s.optTargetPct),
      objective: s.optObjective,
    };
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
              {s.mcOn && (<span className="sub-inline">
                <Seg value={s.mcMode} onChange={(v) => u({ mcMode: v })} options={[["spot", "Spot"], ["hypothetical", "Hypothetical"]]} />
                <Seg value={s.mcPos} onChange={(v) => u({ mcPos: v })} options={[["Sell", "SELL"], ["Buy", "BUY"]]} />
                <input type="number" step="0.1" value={s.mcCost} onChange={(e) => u({ mcCost: e.target.value })} title="cost %/mo" />
              </span>)}
            </div>
          </div>
        </div>

        {/* RIGHT: legs */}
        <div>
          <div className="legs-head">
            <h3>Legs ({s.legs.length}/12)</h3>
            <button className="add" onClick={addLeg} disabled={s.legs.length >= 12}><Plus size={14} /> Add Leg</button>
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
          <div className="modal" onClick={(e) => e.stopPropagation()}>
            <div className="modal-head">
              <h3><Sliders size={16} /> Optimizer</h3>
              <button className="rm" onClick={() => setOptOpen(false)}><X size={16} /></button>
            </div>
            <p className="sub" style={{ margin: "0 0 14px" }}>Sweep parameters over the current strategy. Comma-separated lists; empty = keep the base value. {(() => { const n = Math.max(1, parseNums(s.optEntryDte).length || 1) * Math.max(1, parseNums(s.optExitDte).length || 1) * Math.max(1, parseNums(s.optSlPct).length || 1) * Math.max(1, parseNums(s.optTargetPct).length || 1); return `${n} combos`; })()}</p>
            <div className="opt-grid">
              <div className="fld"><span className="field-label">Entry DTE list</span><input value={s.optEntryDte} onChange={(e) => u({ optEntryDte: e.target.value })} placeholder="1,2,3" /></div>
              <div className="fld"><span className="field-label">Exit DTE list</span><input value={s.optExitDte} onChange={(e) => u({ optExitDte: e.target.value })} placeholder="0,1" /></div>
              <div className="fld"><span className="field-label">Stop-loss % list</span><input value={s.optSlPct} onChange={(e) => u({ optSlPct: e.target.value })} placeholder="25,50,75" /></div>
              <div className="fld"><span className="field-label">Target % list</span><input value={s.optTargetPct} onChange={(e) => u({ optTargetPct: e.target.value })} placeholder="40,60" /></div>
              <div className="fld"><span className="field-label">Objective (rank by)</span>
                <select value={s.optObjective} onChange={(e) => u({ optObjective: e.target.value })}>
                  <option value="TotalPnlPct">Total P&L %</option><option value="Cagr">CAGR</option><option value="CarMdd">CAR / MDD</option>
                </select>
              </div>
            </div>
            <div className="modal-foot">
              <span className="sub">{optStatus}</span>
              <span style={{ display: "flex", gap: 10 }}>
                <button className="opt-open" onClick={downloadOptimZip} disabled={optBusy}><Download size={15} /> Download ZIP</button>
                <button className="run-btn" onClick={runOptimize} disabled={optBusy}><Play size={15} /> {optBusy ? "Optimizing…" : "Run Optimization"}</button>
              </span>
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
                <tbody>{res.trades.map((t) => {
                  const legs = t.legs && t.legs.length ? t.legs : [{}];
                  return legs.map((lg, li) => (
                    <tr key={t.trade_id + "-" + li} className={(li === 0 ? "trade-top " : "leg-sub ") + (t.trade_id % 2 ? "band" : "")}>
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
                <thead><tr><th>#</th><th>Combo</th><th>Trades</th><th>Total P&L %</th><th>Max DD %</th><th>CAGR %</th><th>CAR/MDD</th></tr></thead>
                <tbody>{combos.map((c, i) => (
                  <tr key={i}><td>{i + 1}</td><td>{c.combo}</td><td>{c.trades}</td><td className={cls(c.total_pnl_pct)}>{num(c.total_pnl_pct)}%</td><td className="neg">{num(c.max_dd_pct)}%</td><td className={cls(c.cagr)}>{num(c.cagr)}%</td><td>{num(c.car_mdd)}</td></tr>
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
