import React, { useState } from "react";

const SAMPLE_STRATEGY = {
  symbol: "NIFTY",
  lot_size: 75,
  slippage_pct: 0.0,
  legs: [
    { opt_type: "Ce", side: "Sell", lots: 1, expiry: "Weekly", strike: "Atm",
      entry: { days_before_expiry: 1, minute_of_day: 567 },
      exit: { days_before_expiry: 0, minute_of_day: 915 } },
    { opt_type: "Pe", side: "Sell", lots: 1, expiry: "Weekly", strike: "Atm",
      entry: { days_before_expiry: 1, minute_of_day: 567 },
      exit: { days_before_expiry: 0, minute_of_day: 915 } },
  ],
};

const SAMPLE_OPTIM = {
  base: SAMPLE_STRATEGY,
  from: "2026-01-12",
  to: "2026-02-06",
  entry_dte: [1, 2],
  sl_pct: [25.0, 50.0],
  target_pct: [],
  objective: "TotalPnlPct",
};

const num = (v, d = 2) => (v == null ? "-" : Number(v).toFixed(d));
const cls = (v) => (v >= 0 ? "pos" : "neg");

function Card({ k, v, color }) {
  return (
    <div className="card">
      <div className="k">{k}</div>
      <div className={"v " + (color || "")}>{v}</div>
    </div>
  );
}

function Backtest() {
  const [json, setJson] = useState(JSON.stringify(SAMPLE_STRATEGY, null, 2));
  const [from, setFrom] = useState("2026-01-12");
  const [to, setTo] = useState("2026-02-06");
  const [res, setRes] = useState(null);
  const [err, setErr] = useState(null);
  const [busy, setBusy] = useState(false);

  async function run() {
    setBusy(true); setErr(null); setRes(null);
    try {
      const strategy = JSON.parse(json);
      const r = await fetch("/backtest", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ strategy, from, to }),
      });
      if (!r.ok) throw new Error(await r.text());
      setRes(await r.json());
    } catch (e) { setErr(String(e.message || e)); }
    setBusy(false);
  }

  const s = res?.summary;
  return (
    <div className="wrap">
      <div>
        <div className="row">
          <label>From</label><input value={from} onChange={(e) => setFrom(e.target.value)} />
          <label>To</label><input value={to} onChange={(e) => setTo(e.target.value)} />
          <button className="run" onClick={run} disabled={busy}>{busy ? "Running…" : "Run Backtest"}</button>
        </div>
        <textarea value={json} onChange={(e) => setJson(e.target.value)} spellCheck={false} />
      </div>
      <div>
        {err && <div className="err">{err}</div>}
        {s && (
          <>
            <div className="cards">
              <Card k="Total P&L" v={"₹" + num(s.total_pnl_rupees)} color={cls(s.total_pnl_rupees)} />
              <Card k="NAV %" v={num(s.total_pnl_pct) + "%"} color={cls(s.total_pnl_pct)} />
              <Card k="Trades" v={s.trades} />
              <Card k="Win %" v={num(s.win_pct, 1) + "%"} />
              <Card k="Max DD %" v={num(s.max_dd_pct) + "%"} color="neg" />
              <Card k="CAGR %" v={num(s.cagr) + "%"} color={cls(s.cagr)} />
              <Card k="Live DD %" v={num(s.live_dd_max) + "%"} color="neg" />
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
          </>
        )}
      </div>
    </div>
  );
}

function Optimize() {
  const [json, setJson] = useState(JSON.stringify(SAMPLE_OPTIM, null, 2));
  const [combos, setCombos] = useState(null);
  const [status, setStatus] = useState("");
  const [err, setErr] = useState(null);
  const [busy, setBusy] = useState(false);

  async function run() {
    setBusy(true); setErr(null); setCombos(null); setStatus("submitting…");
    try {
      const spec = JSON.parse(json);
      const r = await fetch("/optimize", {
        method: "POST", headers: { "content-type": "application/json" },
        body: JSON.stringify({ spec }),
      });
      if (!r.ok) throw new Error(await r.text());
      const { job_id } = await r.json();
      setStatus("queued: " + job_id);
      // poll
      for (let i = 0; i < 600; i++) {
        await new Promise((x) => setTimeout(x, 1000));
        const jr = await fetch("/jobs/" + job_id);
        const j = await jr.json();
        setStatus(j.status);
        if (j.status === "done") { setCombos(j.result.combos); break; }
        if (j.status === "failed") { throw new Error(j.error || "job failed"); }
      }
    } catch (e) { setErr(String(e.message || e)); }
    setBusy(false);
  }

  return (
    <div className="wrap">
      <div>
        <div className="row">
          <button className="run" onClick={run} disabled={busy}>{busy ? "Optimizing…" : "Run Optimization"}</button>
          <span className="tag">{status}</span>
        </div>
        <textarea value={json} onChange={(e) => setJson(e.target.value)} spellCheck={false} />
      </div>
      <div>
        {err && <div className="err">{err}</div>}
        {combos && (
          <table>
            <thead><tr><th>Combo</th><th>Trades</th><th>P&L %</th><th>Max DD %</th><th>CAGR %</th><th>CAR/MDD</th></tr></thead>
            <tbody>
              {combos.map((c) => (
                <tr key={c.combo}>
                  <td>{c.combo}</td><td>{c.trades}</td>
                  <td className={cls(c.total_pnl_pct)}>{num(c.total_pnl_pct)}%</td>
                  <td className="neg">{num(c.max_dd_pct)}%</td>
                  <td className={cls(c.cagr)}>{num(c.cagr)}%</td>
                  <td>{num(c.car_mdd)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    </div>
  );
}

export default function App() {
  const [tab, setTab] = useState("backtest");
  return (
    <>
      <header>
        <h1>Intraday Algo</h1>
        <span className="tag">pure-Rust 1-min backtester + optimizer · API :8200</span>
      </header>
      <div className="tabs">
        <button className={tab === "backtest" ? "active" : ""} onClick={() => setTab("backtest")}>Backtest</button>
        <button className={tab === "optimize" ? "active" : ""} onClick={() => setTab("optimize")}>Optimize</button>
      </div>
      {tab === "backtest" ? <Backtest /> : <Optimize />}
    </>
  );
}
