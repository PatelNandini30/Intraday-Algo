// AlgoTest-style parameter-sweep modal: pick axes on the left, choose the search
// method + ranking objective on the right, and launch or download the sweep.
import React from "react";
import { Sliders, X, Download, Play } from "lucide-react";
import { OPT_OBJECTIVES } from "../lib/optimizer";
import { OptParamRow, OptSection, RadioRow, OptStat, optInput } from "./ui";

export default function OptimizerModal({
  s, u, optGroups, optCfgOf, optToggle, optSetItem,
  optAxes, optGridCount, optStatus, optBusy, runOptimize, downloadOptimZip, onClose,
}) {
  return (
    <div className="modal-bg" onClick={onClose}>
      <div onClick={(e) => e.stopPropagation()} style={{ width: "min(980px, 96vw)", maxHeight: "92vh", background: "var(--card-solid)", color: "var(--text)", borderRadius: 12, boxShadow: "0 24px 80px rgba(0,0,0,0.45)", display: "flex", flexDirection: "column", overflow: "hidden", border: "1px solid var(--line)" }}>
        <div style={{ padding: "14px 20px", borderBottom: "1px solid var(--line)", display: "flex", alignItems: "center", justifyContent: "space-between", background: "var(--bg2)" }}>
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <Sliders size={18} color="var(--gold)" />
            <h3 style={{ fontSize: 16, fontWeight: 600, margin: 0 }}>Optimize Strategy</h3>
            <span style={{ fontFamily: "var(--mono)", fontSize: 10, color: "var(--muted)", marginLeft: 6 }}>AlgoTest-style parameter sweep</span>
          </div>
          <button className="rm" onClick={onClose}><X size={18} /></button>
        </div>
        <div style={{ display: "flex", minHeight: 0, flex: 1 }}>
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
  );
}
