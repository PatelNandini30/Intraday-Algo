// Shared presentational primitives used across the builder, optimizer and results.
import React from "react";
import { optValueCount } from "../lib/optimizer";

export const Seg = ({ value, onChange, options, cls2 = "" }) => (
  <div className={"seg " + cls2}>
    {options.map(([v, t]) => (
      <button key={v} className={(value === v ? "on " : "") + (cls2 && v.toLowerCase())} onClick={() => onChange(v)}>{t}</button>
    ))}
  </div>
);

export const Toggle = ({ on, set, label }) => (
  <span className={"tog " + (on ? "on" : "")} onClick={() => set(!on)}>
    <span className="sw" /> {label}
  </span>
);

export const Basis = ({ v, on, pts = true, ul = false }) => (
  <select value={v} onChange={(e) => on(e.target.value)}>
    <option value="Pct">%</option>{pts && <option value="Points">pts</option>}
    {ul && <option value="UnderlyingPct">spot %</option>}
    {ul && <option value="UnderlyingPts">spot pts</option>}
  </select>
);

export const Tile = ({ k, v, c }) => (
  <div className="stat-tile"><div className="k">{k}</div><div className={"v " + (c || "")}>{v}</div></div>
);

// ── Optimizer-modal building blocks ──────────────────────────────────────────
export const optInput = { border: "1px solid var(--line)", borderRadius: 4, background: "var(--card-solid)", color: "var(--text)" };

export function RangeNum({ label, value, onChange }) {
  return (
    <label style={{ flex: 1, fontSize: 10, color: "var(--muted)", display: "flex", flexDirection: "column", gap: 2 }}>{label}
      <input type="number" value={value} onChange={(e) => onChange(e.target.value)} style={{ width: "100%", padding: 4, fontSize: 12, ...optInput }} />
    </label>
  );
}

export function EnumChips({ options, selected, onChange }) {
  const toggle = (o) => onChange(selected.includes(o) ? selected.filter((x) => x !== o) : [...selected, o]);
  return (
    <div style={{ display: "flex", flexWrap: "wrap", gap: 4 }}>
      {options.map((o) => (
        <button key={o} type="button" onClick={() => toggle(o)}
          style={{ padding: "2px 7px", borderRadius: 6, fontSize: 11, cursor: "pointer", border: "1px solid var(--gold)", background: selected.includes(o) ? "var(--gold)" : "transparent", color: selected.includes(o) ? "var(--bg)" : "var(--gold)" }}>{o}</button>
      ))}
    </div>
  );
}

export const OptSection = ({ title, children }) => (
  <div style={{ marginBottom: 14 }}>
    <div style={{ fontSize: 11, fontWeight: 700, textTransform: "uppercase", letterSpacing: "0.06em", color: "var(--muted)", marginBottom: 6 }}>{title}</div>
    {children}
  </div>
);

export const OptStat = ({ label, value }) => (
  <div style={{ display: "flex", justifyContent: "space-between", fontSize: 12, padding: "3px 0" }}>
    <span style={{ color: "var(--muted)" }}>{label}</span><b style={{ fontFamily: "var(--mono)" }}>{value}</b>
  </div>
);

export const RadioRow = ({ value, current, onChange, label, hint }) => (
  <label style={{ display: "flex", alignItems: "flex-start", gap: 8, cursor: "pointer", padding: "3px 0" }}>
    <input type="radio" checked={current === value} onChange={() => onChange(value)} style={{ marginTop: 3 }} />
    <span><div style={{ fontSize: 12, fontWeight: 600 }}>{label}</div><div style={{ fontSize: 10, color: "var(--muted)" }}>{hint}</div></span>
  </label>
);

export function OptParamRow({ item, cfg, onToggle, set }) {
  const on = !!cfg.on;
  return (
    <div style={{ padding: "6px 0", borderBottom: "1px solid var(--line-soft)", opacity: on ? 1 : 0.6 }}>
      <label style={{ display: "flex", alignItems: "center", gap: 8, cursor: "pointer" }}>
        <input type="checkbox" checked={on} onChange={onToggle} />
        <span style={{ fontSize: 12, fontWeight: 500 }}>{item.label}</span>
        {item.unit && <span style={{ fontSize: 10, opacity: 0.5 }}>({item.unit})</span>}
        {on && <span style={{ marginLeft: "auto", fontSize: 10, color: "var(--gold)", fontFamily: "var(--mono)" }}>{optValueCount(item, cfg)} values</span>}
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
