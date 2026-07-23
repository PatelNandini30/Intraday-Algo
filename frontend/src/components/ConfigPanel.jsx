// Left column: the strategy's global configuration — instrument context, trade
// type + timing (adaptive per type), weekday & date-range filters, overall
// stops, spot adjustment / rollover, and the Midcap overlay.
import React from "react";
import { Clock } from "lucide-react";
import { TRADE_TYPES } from "../lib/constants";
import { Seg, Toggle, Basis } from "./ui";
import DateField from "./DateField";

export default function ConfigPanel({ s, u, onFixedCsv, toggleDay, dteMax, dteOptions }) {
  return (
    <div>
      <div className="card">
        <div className="section-heading">Configuration</div>
        <div className="row">
          <div className="fld"><span className="field-label">Lot size</span><input type="number" value={s.lotSize} onChange={(e) => u({ lotSize: e.target.value })} /></div>
          <div className="fld"><span className="field-label">Slippage %</span><input type="number" step="0.1" value={s.slippage} onChange={(e) => u({ slippage: e.target.value })} /></div>
          <div className="fld"><span className="field-label">From</span><DateField value={s.fromDate} onChange={(v) => u({ fromDate: v })} /></div>
          <div className="fld"><span className="field-label">To</span><DateField value={s.toDate} onChange={(v) => u({ toDate: v })} /></div>
        </div>
        <div className="row" style={{ marginTop: 14 }}>
          <div className="fld"><span className="field-label">Trade Type</span>
            <div className="seg tt-seg">
              {TRADE_TYPES.map(([v, t]) => (
                <button key={v} className={s.tradeType === v ? "on" : ""} onClick={() => u({ tradeType: v })}>{t}</button>
              ))}
            </div>
          </div>
          <div className="fld tt-hint"><span className="field-label">&nbsp;</span>
            <span className="sub">{s.tradeType === "Intraday" ? "Same-day entry & exit" : s.tradeType === "Btst" ? "Enter today, exit next trading day" : "Hold across days by DTE"}</span>
          </div>
        </div>
        <div className="row" style={{ marginTop: 12 }}>
          {s.tradeType === "Positional" && (
            <div className="fld"><span className="field-label">Entry: days before expiry</span><select value={s.entryDte} onChange={(e) => u({ entryDte: +e.target.value })} title={`0–${dteMax} (${dteMax === 4 ? "weekly" : "monthly"})`}>{dteOptions.map((d) => <option key={d} value={d}>{d}</option>)}</select></div>
          )}
          <div className="fld"><span className="field-label"><Clock size={11} /> Entry Time</span><input type="time" value={s.entryTime} onChange={(e) => u({ entryTime: e.target.value })} /></div>
          {s.tradeType === "Positional" && (
            <div className="fld"><span className="field-label">Exit: days before expiry</span><select value={s.exitDte} onChange={(e) => u({ exitDte: +e.target.value })} title={`0–${dteMax} (${dteMax === 4 ? "weekly" : "monthly"})`}>{dteOptions.map((d) => <option key={d} value={d}>{d}</option>)}</select></div>
          )}
          <div className="fld"><span className="field-label"><Clock size={11} /> {s.tradeType === "Btst" ? "Exit Time (day 1)" : "Square-off Time"}</span><input type="time" value={s.exitTime} onChange={(e) => u({ exitTime: e.target.value })} /></div>
          {s.tradeType === "Btst" && (
            <div className="fld"><span className="field-label">&nbsp;</span>
              <span className="sub-inline">
                <Toggle on={s.btstRestartOn} set={(v) => u({ btstRestartOn: v })} label="Delayed Restart" />
                {s.btstRestartOn && <input type="time" value={s.btstRestart} onChange={(e) => u({ btstRestart: e.target.value })} title="exit the overnight leg at this minute next day (instead of the leg's exit time)" />}
              </span>
            </div>
          )}
        </div>
        <div className="row" style={{ marginTop: 12, alignItems: "center" }}>
          <div className="fld"><span className="field-label">Entry Weekdays</span>
            <div className="wd-chips">
              {s.weekdays.map((d) => (
                <button key={d.n} className={"wd-chip" + (d.on ? " on" : "")} onClick={() => toggleDay(d.n)}>{d.label}</button>
              ))}
            </div>
          </div>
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
                {" · "}<a style={{ cursor: "pointer", color: "var(--gold)" }} onClick={() => u({ fixedDates: [], fixedRanges: [] })}>clear</a>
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
        {s.tradeType === "Positional" && (() => {
          const hasWeekly = s.legs.some((l) => l.expiry === "Weekly" || l.expiry === "NextWeekly");
          const hasMonthly = s.legs.some((l) => l.expiry === "Monthly" || l.expiry === "NextMonthly");
          const mixed = hasWeekly && hasMonthly;
          return (
            <div className="lc-advrow" style={{ marginTop: 8, opacity: mixed ? 1 : 0.55 }}>
              <Toggle on={mixed && s.syncWeeklyRoll} set={(v) => { if (mixed) u({ syncWeeklyRoll: v }); }} label="Weekly-synced monthly roll" />
              {mixed && s.syncWeeklyRoll && (<span className="sub-inline">
                <span className="sub">monthly leg in expiry week</span>
                <Seg value={s.monthlyExpiryShift ? "shift" : "cont"} onChange={(v) => u({ monthlyExpiryShift: v === "shift" })}
                  options={[["shift", "Shift"], ["cont", "Continue"]]} />
              </span>)}
              {!mixed && <span className="sub" style={{ marginLeft: 4 }}>add a Weekly + a Monthly leg to enable</span>}
            </div>
          );
        })()}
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
  );
}
