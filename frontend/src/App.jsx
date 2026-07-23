import React, { useState, useEffect, useMemo } from "react";
import { Play, Sliders } from "lucide-react";
import { sleep, toIsoDate } from "./lib/format";
import { INDEXES, DEFAULT, newLeg } from "./lib/constants";
import { buildStrategy, buildExcelFileName } from "./lib/strategy";
import { expandOptSchema, expandRange } from "./lib/optimizer";
import Header from "./components/Header";
import ConfigPanel from "./components/ConfigPanel";
import LegBuilder from "./components/LegBuilder";
import LegCard from "./components/LegCard";
import OptimizerModal from "./components/OptimizerModal";
import ResultsPanel from "./components/ResultsPanel";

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
  // When expiry mix tightens the cap (monthly -> weekly), pull DTE values into range.
  useEffect(() => {
    setS((x) => {
      const e2 = clampDte(x.entryDte), x2 = clampDte(x.exitDte);
      return e2 === x.entryDte && x2 === x.exitDte ? x : { ...x, entryDte: e2, exitDte: x2 };
    });
  }, [dteMax]);

  const setLeg = (i, p) => setS((x) => ({ ...x, legs: x.legs.map((l, j) => (j === i ? { ...l, ...p } : l)) }));
  const setDraft = (p) => setS((x) => ({ ...x, draft: { ...x.draft, ...p } }));
  const addDraftLeg = () => setS((x) => (x.legs.length >= 12 ? x : { ...x, legs: [...x.legs, { ...x.draft }] }));
  const rmLeg = (i) => setS((x) => ({ ...x, legs: x.legs.filter((_, j) => j !== i) }));
  const toggleDay = (n) => setS((x) => ({ ...x, weekdays: x.weekdays.map((d) => (d.n === n ? { ...d, on: !d.on } : d)) }));

  function onFixedCsv(e) {
    const f = e.target.files && e.target.files[0];
    if (!f) return;
    const r = new FileReader();
    r.onload = () => {
      // A line with TWO dates = a patch (date range / segment): take all trades
      // inside, square off at patch end (FILTER END), no re-entry after. A line
      // with ONE date = a single fixed-entry day (allow-list).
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

  function midcapBody() {
    return s.mcOn
      ? { symbol: s.mcSymbol, mode: s.mcMode, position: s.mcPos, cost: Number(s.mcCost), spot_adjust: s.msaOn ? { dir: s.msaDir, basis: s.msaBasis, value: Number(s.msaVal) } : null }
      : undefined;
  }

  async function run() {
    // With Re-entry Rollover ON, exit DTE is measured against the NEXT expiry, so
    // entry DTE ≤ exit DTE (incl. 0/0) is valid. Otherwise entry must precede exit.
    // Intraday/BTST ignore DTE entirely, so the check does not apply.
    if (s.tradeType === "Positional" && !s.rollOn && +s.entryDte <= +s.exitDte) {
      setErr(`Invalid DTE: Entry days before expiry (${s.entryDte}) must be greater than exit days (${s.exitDte}). Lower DTE is a later calendar date, so entry would fall after exit. (Turn on Re-entry Rollover to roll into the next expiry.)`);
      return;
    }
    setBusy(true); setErr(null); setRes(null); setOverlay(null);
    try {
      const body = { strategy: buildStrategy(s), from: toIsoDate(s.fromDate), to: toIsoDate(s.toDate) };
      if (s.mcOn) body.midcap = midcapBody();
      const r = await fetch("/backtest", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
      if (!r.ok) throw new Error(await r.text());
      const data = await r.json();
      setRes(data); setOverlay(data.overlay || null); setTab("trades");
    } catch (e) { setErr(String(e.message || e)); }
    setBusy(false);
  }

  async function downloadBlob(path, ext) {
    const body = { strategy: buildStrategy(s), from: toIsoDate(s.fromDate), to: toIsoDate(s.toDate) };
    if (s.mcOn) body.midcap = midcapBody();
    const r = await fetch(path, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    if (!r.ok) throw new Error(await r.text());
    const url = URL.createObjectURL(await r.blob());
    const a = document.createElement("a");
    a.href = url; a.download = buildExcelFileName(s, ext); a.click();
    URL.revokeObjectURL(url);
  }

  async function exportXlsx() {
    try { await downloadBlob("/backtest/xlsx", "xlsx"); } catch (e) { setErr(String(e.message || e)); }
  }

  // ── Optimizer parameter config, keyed by the schema item's `key` ────────────
  const optItems = expandOptSchema(s.legs.length);
  const optGroups = useMemo(() => {
    const out = [], m = {};
    for (const it of optItems) {
      if (!m[it.group]) { m[it.group] = []; out.push([it.group, m[it.group]]); }
      m[it.group].push(it);
    }
    return out;
  }, [optItems]);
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
    const spec = { base: buildStrategy(s), from: toIsoDate(s.fromDate), to: toIsoDate(s.toDate), axes, method, objective: s.optObjective };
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
      const url = URL.createObjectURL(await r.blob());
      const a = document.createElement("a");
      a.href = url; a.download = buildExcelFileName(s, "zip"); a.click();
      URL.revokeObjectURL(url);
      setOptStatus("ZIP downloaded");
    } catch (e) { setErr(String(e.message || e)); }
    setOptBusy(false);
  }

  // ── Derived results data ────────────────────────────────────────────────────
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
      <Header light={light} setLight={setLight} />

      <div className="strip">
        {INDEXES.map((x) => <button key={x} className={"sym " + (s.symbol === x ? "on" : "")} onClick={() => u({ symbol: x })}>{x}</button>)}
      </div>

      <div className="grid">
        <ConfigPanel s={s} u={u} onFixedCsv={onFixedCsv} toggleDay={toggleDay} dteMax={dteMax} dteOptions={dteOptions} />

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
        <OptimizerModal
          s={s} u={u} optGroups={optGroups} optCfgOf={optCfgOf} optToggle={optToggle} optSetItem={optSetItem}
          optAxes={optAxes} optGridCount={optGridCount} optStatus={optStatus} optBusy={optBusy}
          runOptimize={runOptimize} downloadOptimZip={downloadOptimZip} onClose={() => setOptOpen(false)}
        />
      )}

      {(sm || combos) && (
        <ResultsPanel
          res={res} overlay={overlay} combos={combos} sm={sm} tab={tab} setTab={setTab}
          exportXlsx={exportXlsx} downloadOptimZip={downloadOptimZip} optBusy={optBusy}
          monthly={monthly} equity={equity} ddData={ddData}
        />
      )}
    </>
  );
}
