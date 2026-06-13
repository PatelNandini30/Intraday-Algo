import React, { useState } from "react";

// ---- helpers ---------------------------------------------------------------
const toMin = (hhmm) => {
  const [h, m] = hhmm.split(":").map(Number);
  return h * 60 + m;
};
const num = (v, d = 2) => (v == null || isNaN(v) ? "-" : Number(v).toFixed(d));
const cls = (v) => (v >= 0 ? "pos" : "neg");

const INDEXES = ["NIFTY", "MIDCPNIFTY", "BANKNIFTY", "FINNIFTY"];
const EXPIRIES = [
  ["Weekly", "Weekly"],
  ["NextWeekly", "Next Weekly"],
  ["Monthly", "Monthly"],
  ["NextMonthly", "Next Monthly"],
];
const STRIKE_MODES = [
  ["Atm", "ATM"],
  ["Otm", "OTM (n strikes)"],
  ["Itm", "ITM (n strikes)"],
  ["PctOfAtm", "% of ATM"],
  ["ClosestPremium", "Closest Premium"],
  ["PremiumGte", "Premium ≥"],
  ["PremiumLte", "Premium ≤"],
  ["PremiumRange", "Premium Range"],
  ["StraddleWidth", "Straddle Width"],
  ["AtmStraddlePremPct", "ATM Straddle %"],
];

const newLeg = (opt = "Ce", side = "Sell") => ({
  side,
  lots: 1,
  opt,
  expiry: "Weekly",
  strikeMode: "Atm",
  sVal: 1,
  sDir: 1,
  sLow: 30,
  sHigh: 100,
  sMult: 0.5,
  slOn: false,
  slBasis: "Pct",
  slVal: 30,
  tgtOn: false,
  tgtBasis: "Pct",
  tgtVal: 40,
  trOn: false,
  trBasis: "Pct",
  trTrigger: 20,
  trTrail: 10,
  reOn: false,
  reMax: 1,
  reFresh: true,
});

// Map a leg's UI strike fields → engine StrikeMode JSON (serde enum shape).
function buildStrike(l) {
  switch (l.strikeMode) {
    case "Atm": return "Atm";
    case "Otm": return { Otm: Number(l.sVal) };
    case "Itm": return { Itm: Number(l.sVal) };
    case "PctOfAtm": return { PctOfAtm: { pct: Number(l.sVal), dir: Number(l.sDir) } };
    case "ClosestPremium": return { ClosestPremium: Number(l.sVal) };
    case "PremiumGte": return { PremiumGte: Number(l.sVal) };
    case "PremiumLte": return { PremiumLte: Number(l.sVal) };
    case "PremiumRange": return { PremiumRange: { lower: Number(l.sLow), upper: Number(l.sHigh) } };
    case "StraddleWidth": return { StraddleWidth: { mult: Number(l.sMult), dir: Number(l.sDir) } };
    case "AtmStraddlePremPct": return { AtmStraddlePremPct: Number(l.sVal) };
    default: return "Atm";
  }
}

function buildStrategy(s) {
  const entry = { days_before_expiry: Number(s.entryDte), minute_of_day: toMin(s.entryTime) };
  const exit = { days_before_expiry: Number(s.exitDte), minute_of_day: toMin(s.exitTime) };
  const legs = s.legs.map((l) => ({
    opt_type: l.opt,
    side: l.side,
    lots: Number(l.lots),
    expiry: l.expiry,
    strike: buildStrike(l),
    entry,
    exit,
    stop: {
      sl: l.slOn ? { basis: l.slBasis, value: Number(l.slVal) } : null,
      target: l.tgtOn ? { basis: l.tgtBasis, value: Number(l.tgtVal) } : null,
      trail: l.trOn ? { basis: l.trBasis, trigger: Number(l.trTrigger), trail: Number(l.trTrail) } : null,
    },
    re_entry: l.reOn ? { max: Number(l.reMax), fresh: l.reFresh } : null,
  }));
  const overall =
    s.ovSlOn || s.ovTgtOn
      ? {
          sl: s.ovSlOn ? { basis: s.ovBasis, value: Number(s.ovSlVal) } : null,
          target: s.ovTgtOn ? { basis: s.ovBasis, value: Number(s.ovTgtVal) } : null,
        }
      : null;
  const days = s.weekdays.filter((d) => d.on).map((d) => d.n);
  const filter = days.length && days.length < 5 ? { weekdays: days, allow_dates: [], block_dates: [] } : null;
  return {
    symbol: s.symbol,
    lot_size: Number(s.lotSize),
    slippage_pct: Number(s.slippage),
    overall,
    filter,
    legs,
  };
}

// ---- small inputs ----------------------------------------------------------
const Field = ({ label, children }) => (
  <label className="fld"><span>{label}</span>{children}</label>
);

function StrikeCell({ leg, set }) {
  const m = leg.strikeMode;
  return (
    <div className="strike">
      <select value={m} onChange={(e) => set({ strikeMode: e.target.value })}>
        {STRIKE_MODES.map(([v, t]) => <option key={v} value={v}>{t}</option>)}
      </select>
      {(m === "Otm" || m === "Itm") && (
        <input type="number" min="0" value={leg.sVal} onChange={(e) => set({ sVal: e.target.value })} title="strikes" />
      )}
      {m === "PctOfAtm" && (
        <>
          <input type="number" step="0.5" value={leg.sVal} onChange={(e) => set({ sVal: e.target.value })} title="%" />
          <select value={leg.sDir} onChange={(e) => set({ sDir: e.target.value })}>
            <option value={1}>+</option><option value={-1}>−</option>
          </select>
        </>
      )}
      {(m === "ClosestPremium" || m === "PremiumGte" || m === "PremiumLte" || m === "AtmStraddlePremPct") && (
        <input type="number" step="1" value={leg.sVal} onChange={(e) => set({ sVal: e.target.value })} title="₹ / %" />
      )}
      {m === "PremiumRange" && (
        <>
          <input type="number" value={leg.sLow} onChange={(e) => set({ sLow: e.target.value })} title="low" />
          <input type="number" value={leg.sHigh} onChange={(e) => set({ sHigh: e.target.value })} title="high" />
        </>
      )}
      {m === "StraddleWidth" && (
        <>
          <input type="number" step="0.1" value={leg.sMult} onChange={(e) => set({ sMult: e.target.value })} title="× straddle" />
          <select value={leg.sDir} onChange={(e) => set({ sDir: e.target.value })}>
            <option value={1}>+</option><option value={-1}>−</option>
          </select>
        </>
      )}
    </div>
  );
}

function LegRow({ leg, idx, set, remove }) {
  const u = (patch) => set(idx, patch);
  return (
    <div className="leg">
      <div className="leg-top">
        <button className={"bs " + (leg.side === "Buy" ? "buy" : "sell")} onClick={() => u({ side: leg.side === "Buy" ? "Sell" : "Buy" })}>
          {leg.side === "Buy" ? "BUY" : "SELL"}
        </button>
        <input className="lots" type="number" min="1" value={leg.lots} onChange={(e) => u({ lots: e.target.value })} title="lots" />
        <div className="seg">
          <button className={leg.opt === "Ce" ? "on" : ""} onClick={() => u({ opt: "Ce" })}>CE</button>
          <button className={leg.opt === "Pe" ? "on" : ""} onClick={() => u({ opt: "Pe" })}>PE</button>
        </div>
        <select value={leg.expiry} onChange={(e) => u({ expiry: e.target.value })}>
          {EXPIRIES.map(([v, t]) => <option key={v} value={v}>{t}</option>)}
        </select>
        <StrikeCell leg={leg} set={u} />
        <button className="rm" onClick={() => remove(idx)} title="remove leg">✕</button>
      </div>
      <div className="leg-opts">
        <label className={leg.slOn ? "chip on" : "chip"}>
          <input type="checkbox" checked={leg.slOn} onChange={(e) => u({ slOn: e.target.checked })} /> SL
          {leg.slOn && (<><input type="number" value={leg.slVal} onChange={(e) => u({ slVal: e.target.value })} /><Basis v={leg.slBasis} on={(x) => u({ slBasis: x })} /></>)}
        </label>
        <label className={leg.tgtOn ? "chip on" : "chip"}>
          <input type="checkbox" checked={leg.tgtOn} onChange={(e) => u({ tgtOn: e.target.checked })} /> Target
          {leg.tgtOn && (<><input type="number" value={leg.tgtVal} onChange={(e) => u({ tgtVal: e.target.value })} /><Basis v={leg.tgtBasis} on={(x) => u({ tgtBasis: x })} /></>)}
        </label>
        <label className={leg.trOn ? "chip on" : "chip"}>
          <input type="checkbox" checked={leg.trOn} onChange={(e) => u({ trOn: e.target.checked })} /> Trail
          {leg.trOn && (<>
            <input type="number" value={leg.trTrigger} onChange={(e) => u({ trTrigger: e.target.value })} title="trigger" />
            <input type="number" value={leg.trTrail} onChange={(e) => u({ trTrail: e.target.value })} title="trail" />
            <Basis v={leg.trBasis} on={(x) => u({ trBasis: x })} />
          </>)}
        </label>
        <label className={leg.reOn ? "chip on" : "chip"}>
          <input type="checkbox" checked={leg.reOn} onChange={(e) => u({ reOn: e.target.checked })} /> Re-entry
          {leg.reOn && (<>
            <input type="number" min="1" value={leg.reMax} onChange={(e) => u({ reMax: e.target.value })} title="max" />
            <select value={leg.reFresh ? "1" : "0"} onChange={(e) => u({ reFresh: e.target.value === "1" })}>
              <option value="1">fresh</option><option value="0">fixed</option>
            </select>
          </>)}
        </label>
      </div>
    </div>
  );
}

const Basis = ({ v, on }) => (
  <select value={v} onChange={(e) => on(e.target.value)}>
    <option value="Pct">%</option><option value="Points">pts</option>
  </select>
);

// ---- main app --------------------------------------------------------------
const DEFAULT = {
  symbol: "NIFTY",
  lotSize: 75,
  slippage: 0,
  fromDate: "2025-01-01",
  toDate: "2026-02-06",
  entryDte: 1,
  exitDte: 0,
  entryTime: "09:20",
  exitTime: "15:15",
  weekdays: [
    { n: 1, label: "Mon", on: true }, { n: 2, label: "Tue", on: true },
    { n: 3, label: "Wed", on: true }, { n: 4, label: "Thu", on: true },
    { n: 5, label: "Fri", on: true },
  ],
  ovSlOn: false, ovTgtOn: false, ovBasis: "PremiumPct", ovSlVal: 30, ovTgtVal: 50,
  mcOn: false, mcSymbol: "MIDCPNIFTY", mcMode: "hypothetical", mcPos: "Sell", mcCost: 1.0,
  legs: [newLeg("Ce", "Sell"), newLeg("Pe", "Sell")],
};

export default function App() {
  const [s, setS] = useState(DEFAULT);
  const [res, setRes] = useState(null);
  const [overlay, setOverlay] = useState(null);
  const [err, setErr] = useState(null);
  const [busy, setBusy] = useState(false);
  const u = (patch) => setS((p) => ({ ...p, ...patch }));
  const setLeg = (i, patch) => setS((p) => ({ ...p, legs: p.legs.map((l, j) => (j === i ? { ...l, ...patch } : l)) }));
  const addLeg = () => setS((p) => ({ ...p, legs: [...p.legs, newLeg()] }));
  const rmLeg = (i) => setS((p) => ({ ...p, legs: p.legs.filter((_, j) => j !== i) }));
  const toggleDay = (n) => setS((p) => ({ ...p, weekdays: p.weekdays.map((d) => (d.n === n ? { ...d, on: !d.on } : d)) }));

  async function run() {
    setBusy(true); setErr(null); setRes(null); setOverlay(null);
    try {
      const strategy = buildStrategy(s);
      const body = { strategy, from: s.fromDate, to: s.toDate };
      if (s.mcOn) body.midcap = { symbol: s.mcSymbol, mode: s.mcMode, position: s.mcPos, cost: Number(s.mcCost) };
      const r = await fetch("/backtest", {
        method: "POST", headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
      });
      if (!r.ok) throw new Error(await r.text());
      const data = await r.json();
      setRes(data);
      setOverlay(data.overlay || null);
    } catch (e) { setErr(String(e.message || e)); }
    setBusy(false);
  }

  const sm = res?.summary;
  return (
    <>
      <header>
        <h1>Intraday Algo</h1>
        <span className="tag">1-min backtester + optimizer · live data {s.symbol}</span>
      </header>

      <div className="builder">
        {/* settings bar */}
        <div className="bar">
          <Field label="Index">
            <select value={s.symbol} onChange={(e) => u({ symbol: e.target.value })}>
              {INDEXES.map((x) => <option key={x} value={x}>{x}</option>)}
            </select>
          </Field>
          <Field label="Lot size"><input type="number" value={s.lotSize} onChange={(e) => u({ lotSize: e.target.value })} /></Field>
          <Field label="Slippage %"><input type="number" step="0.1" value={s.slippage} onChange={(e) => u({ slippage: e.target.value })} /></Field>
          <Field label="From"><input value={s.fromDate} onChange={(e) => u({ fromDate: e.target.value })} /></Field>
          <Field label="To"><input value={s.toDate} onChange={(e) => u({ toDate: e.target.value })} /></Field>
        </div>

        {/* entry / exit */}
        <div className="bar">
          <Field label="Entry: days before expiry"><input type="number" value={s.entryDte} onChange={(e) => u({ entryDte: e.target.value })} /></Field>
          <Field label="Entry time"><input type="time" value={s.entryTime} onChange={(e) => u({ entryTime: e.target.value })} /></Field>
          <Field label="Exit: days before expiry"><input type="number" value={s.exitDte} onChange={(e) => u({ exitDte: e.target.value })} /></Field>
          <Field label="Exit time"><input type="time" value={s.exitTime} onChange={(e) => u({ exitTime: e.target.value })} /></Field>
          <Field label="Trade on">
            <div className="days">
              {s.weekdays.map((d) => (
                <button key={d.n} className={d.on ? "on" : ""} onClick={() => toggleDay(d.n)}>{d.label}</button>
              ))}
            </div>
          </Field>
        </div>

        {/* legs */}
        <div className="legs-head">
          <h3>Legs</h3>
          <button className="add" onClick={addLeg}>+ Add leg</button>
        </div>
        {s.legs.map((l, i) => <LegRow key={i} leg={l} idx={i} set={setLeg} remove={rmLeg} />)}

        {/* overall + midcap */}
        <div className="bar wrap">
          <label className={s.ovSlOn ? "chip on" : "chip"}>
            <input type="checkbox" checked={s.ovSlOn} onChange={(e) => u({ ovSlOn: e.target.checked })} /> Overall SL
            {s.ovSlOn && <input type="number" value={s.ovSlVal} onChange={(e) => u({ ovSlVal: e.target.value })} />}
          </label>
          <label className={s.ovTgtOn ? "chip on" : "chip"}>
            <input type="checkbox" checked={s.ovTgtOn} onChange={(e) => u({ ovTgtOn: e.target.checked })} /> Overall Target
            {s.ovTgtOn && <input type="number" value={s.ovTgtVal} onChange={(e) => u({ ovTgtVal: e.target.value })} />}
          </label>
          {(s.ovSlOn || s.ovTgtOn) && (
            <select value={s.ovBasis} onChange={(e) => u({ ovBasis: e.target.value })}>
              <option value="PremiumPct">% of premium</option>
              <option value="Amount">₹ MTM</option>
            </select>
          )}
        </div>

        <div className="bar wrap">
          <label className={s.mcOn ? "chip on" : "chip"}>
            <input type="checkbox" checked={s.mcOn} onChange={(e) => u({ mcOn: e.target.checked })} /> NIFTY+Midcap overlay
          </label>
          {s.mcOn && (
            <>
              <select value={s.mcMode} onChange={(e) => u({ mcMode: e.target.value })}>
                <option value="spot">spot</option><option value="hypothetical">hypothetical</option>
              </select>
              <select value={s.mcPos} onChange={(e) => u({ mcPos: e.target.value })}>
                <option value="Sell">SELL</option><option value="Buy">BUY</option>
              </select>
              <Field label="cost %/mo"><input type="number" step="0.1" value={s.mcCost} onChange={(e) => u({ mcCost: e.target.value })} /></Field>
            </>
          )}
        </div>

        <div className="runbar">
          <button className="run" onClick={run} disabled={busy}>{busy ? "Running…" : "▶ Run Backtest"}</button>
          {err && <span className="err">{err}</span>}
        </div>
      </div>

      {/* results */}
      {sm && (
        <div className="results">
          <div className="cards">
            <Card k="Total P&L" v={"₹" + num(sm.total_pnl_rupees)} c={cls(sm.total_pnl_rupees)} />
            <Card k="NAV %" v={num(sm.total_pnl_pct) + "%"} c={cls(sm.total_pnl_pct)} />
            <Card k="Trades" v={sm.trades} />
            <Card k="Win %" v={num(sm.win_pct, 1) + "%"} />
            <Card k="Max DD %" v={num(sm.max_dd_pct) + "%"} c="neg" />
            <Card k="Live DD %" v={num(sm.live_dd_max) + "%"} c="neg" />
            <Card k="CAGR %" v={num(sm.cagr) + "%"} c={cls(sm.cagr)} />
            <Card k="CAR/MDD" v={num(sm.car_mdd)} />
          </div>
          <table>
            <thead><tr><th>Entry</th><th>Exit</th><th>P&L %</th><th>₹ P&L</th><th>Cum</th><th>DD %</th><th>Final MAE</th><th>Live DD</th></tr></thead>
            <tbody>
              {res.trades.map((t) => (
                <tr key={t.trade_id}>
                  <td>{t.entry}</td><td>{t.exit}</td>
                  <td className={cls(t.pnl_pct)}>{num(t.pnl_pct)}%</td>
                  <td className={cls(t.net_pnl_rupees)}>{num(t.net_pnl_rupees)}</td>
                  <td>{num(t.cumulative)}</td>
                  <td className="neg">{num(t.dd_pct)}%</td>
                  <td className="neg">{num(t.final_mae)}%</td>
                  <td className="neg">{num(t.live_dd)}%</td>
                </tr>
              ))}
            </tbody>
          </table>

          {overlay && (
            <div className="overlay-box">
              <h3>NIFTY + Midcap combined overlay</h3>
              <div className="cards">
                <Card k="Combined %" v={num(overlay.combined_total_pct) + "%"} c={cls(overlay.combined_total_pct)} />
                <Card k="Combined Max DD" v={num(overlay.combined_max_dd_pct) + "%"} c="neg" />
                <Card k="Combined Live DD" v={num(overlay.combined_live_dd_max) + "%"} c="neg" />
              </div>
              <table>
                <thead><tr><th>Entry</th><th>NIFTY %</th><th>Midcap %</th><th>Combined %</th><th>Comb Cum</th><th>Comb Live DD</th></tr></thead>
                <tbody>
                  {overlay.trades.map((c, i) => (
                    <tr key={i}>
                      <td>{c.entry}</td>
                      <td className={cls(c.nifty_pnl_pct)}>{num(c.nifty_pnl_pct)}%</td>
                      <td className={cls(c.midcap_leg_pnl_pct)}>{num(c.midcap_leg_pnl_pct)}%</td>
                      <td className={cls(c.combined_net_pct)}>{num(c.combined_net_pct)}%</td>
                      <td>{num(c.combined_cumulative)}</td>
                      <td className="neg">{num(c.combined_live_dd)}%</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}
    </>
  );
}

const Card = ({ k, v, c }) => (
  <div className="card"><div className="k">{k}</div><div className={"v " + (c || "")}>{v}</div></div>
);
