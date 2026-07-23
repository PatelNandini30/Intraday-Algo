// Results view: KPI tiles, equity / drawdown charts, monthly returns, and the
// three tradesheet tabs (per-leg tradesheet, Midcap combined, optimizer combos).
import React, { useState, useEffect } from "react";
import { Download } from "lucide-react";
import { AreaChart, Area, XAxis, YAxis, Tooltip, ResponsiveContainer, ReferenceLine } from "recharts";
import { num, cls, MONTHS } from "../lib/format";
import { Tile } from "./ui";

const PAGE_SIZE = 20;

export default function ResultsPanel({
  res, overlay, combos, sm, tab, setTab, exportXlsx, downloadOptimZip, optBusy, monthly, equity, ddData,
}) {
  // Paginate the active table 20 rows (trades/combos) at a time — like AlgoTest.
  const [page, setPage] = useState(0);
  useEffect(() => { setPage(0); }, [tab, res, overlay, combos]);
  const activeLen = tab === "trades" ? (res?.trades.length || 0)
    : tab === "combined" ? (overlay?.trades.length || 0)
    : tab === "optimizer" ? (combos?.length || 0) : 0;
  const pageCount = Math.max(1, Math.ceil(activeLen / PAGE_SIZE));
  const p = Math.min(page, pageCount - 1);
  const start = p * PAGE_SIZE;
  const end = Math.min(start + PAGE_SIZE, activeLen);

  const Pager = () => activeLen > PAGE_SIZE ? (
    <div className="pager">
      <button onClick={() => setPage(0)} disabled={p === 0}>« First</button>
      <button onClick={() => setPage(p - 1)} disabled={p === 0}>‹ Prev</button>
      <span className="pager-info">{start + 1}–{end} <span className="dim">of</span> {activeLen}</span>
      <button onClick={() => setPage(p + 1)} disabled={p >= pageCount - 1}>Next ›</button>
      <button onClick={() => setPage(pageCount - 1)} disabled={p >= pageCount - 1}>Last »</button>
      <span className="pager-page">Page {p + 1} / {pageCount}</span>
    </div>
  ) : null;

  return (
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
              <defs><linearGradient id="eq" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stopColor="#f2b53a" stopOpacity={0.45} /><stop offset="100%" stopColor="#f2b53a" stopOpacity={0} /></linearGradient></defs>
              <XAxis dataKey="x" hide /><YAxis width={48} tick={{ fontSize: 10, fill: "#8592a8" }} domain={["auto", "auto"]} />
              <Tooltip contentStyle={{ fontSize: 12, background: "var(--card-solid)", border: "1px solid var(--line)", borderRadius: 8 }} />
              <ReferenceLine y={100} stroke="#556074" strokeDasharray="3 3" />
              <Area type="monotone" dataKey="cum" stroke="#f2b53a" fill="url(#eq)" strokeWidth={2} />
            </AreaChart>
          </ResponsiveContainer>
        </div>

        <div className="chart-panel">
          <h4>Drawdown %</h4>
          <ResponsiveContainer width="100%" height={170}>
            <AreaChart data={ddData} margin={{ left: 6, right: 6, top: 6 }}>
              <defs><linearGradient id="dd" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stopColor="#ff6b74" stopOpacity={0.38} /><stop offset="100%" stopColor="#ff6b74" stopOpacity={0} /></linearGradient></defs>
              <XAxis dataKey="x" hide /><YAxis width={48} tick={{ fontSize: 10, fill: "#8592a8" }} />
              <Tooltip contentStyle={{ fontSize: 12, background: "var(--card-solid)", border: "1px solid var(--line)", borderRadius: 8 }} />
              <Area type="monotone" dataKey="dd" stroke="#ff6b74" fill="url(#dd)" strokeWidth={2} />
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
            <tbody>{res.trades.slice(start, end).map((t, i) => {
              const ti = start + i;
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
            <tbody>{overlay.trades.slice(start, end).map((c, i) => (
              <tr key={start + i}>
                <td>{c.trade_id ?? start + i + 1}</td><td>{c.entry}</td><td>{c.exit}</td>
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
            <tbody>{combos.slice(start, end).map((c, i) => (
              <tr key={start + i}><td>{start + i + 1}</td><td>{c.combo}</td><td>{c.trades}</td><td className={cls(c.total_pnl_pct)}>{num(c.total_pnl_pct)}%</td><td>{num(c.win_pct)}%</td><td className="neg">{num(c.max_dd_pct)}%</td><td className={cls(c.cagr)}>{num(c.cagr)}%</td><td>{num(c.car_mdd)}</td><td>{num(c.car_mdd_live)}</td><td className="neg">{num(c.live_dd_max)}%</td><td>{num(c.recovery_factor)}</td></tr>
            ))}</tbody>
          </table>
        )}
      </div>
      <Pager />
    </div>
  );
}
