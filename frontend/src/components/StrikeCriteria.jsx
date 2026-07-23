// Strike-selection controls: a criteria dropdown plus the inputs that criterion
// needs (strike ladder, delta target, premium, range, straddle width, % of ATM…).
import React from "react";
import { CRITERIA, STRIKE_TYPES } from "../lib/constants";
import { Seg } from "./ui";

export default function StrikeCriteria({ leg, u }) {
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
      {leg.criteria === "delta" && (<>
        <input type="number" step="0.05" min="0" max="1" value={leg.delta} onChange={(e) => u({ delta: e.target.value })} title="target |delta| (0–1)" style={{ width: 70 }} />
        <span className="sub">|Δ| target</span>
      </>)}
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
        <select value={(leg.opt === "Ce") === (Number(leg.dir) >= 0) ? "OTM" : "ITM"}
          onChange={(e) => { const otm = e.target.value === "OTM"; u({ dir: ((leg.opt === "Ce") === otm) ? 1 : -1 }); }}
          style={{ width: 84 }}>
          <option value="OTM">OTM</option><option value="ITM">ITM</option>
        </select>
        <input type="number" step="0.5" value={leg.pct} onChange={(e) => u({ pct: e.target.value })} title="% of ATM" style={{ width: 70 }} />
        <span className="sub">% of ATM</span>
      </>)}
      {leg.criteria === "atm_straddle_prem_pct" && (
        <input type="number" value={leg.pct} onChange={(e) => u({ pct: e.target.value })} title="% of straddle" />
      )}
    </div>
  );
}
