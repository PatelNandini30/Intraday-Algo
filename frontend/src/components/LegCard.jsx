// A single committed leg with its full advanced-rules panel (SL / target / trail
// / SL-buffer / breakeven / re-entry / strike buffer / Wait & Trade).
import React from "react";
import { Trash2 } from "lucide-react";
import { EXPIRIES, STRIKE_GAPS, STRIKE_TYPES, RE_MODES } from "../lib/constants";
import { Seg, Toggle, Basis } from "./ui";
import StrikeCriteria from "./StrikeCriteria";

export default function LegCard({ leg, idx, set, remove }) {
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
          <div className="lc-advrow">
            <Toggle on={leg.wtOn} set={(v) => u({ wtOn: v })} label="Wait & Trade" />
            {leg.wtOn && <span className="sub-inline">
              <span className="sub">enter when premium</span>
              <Seg value={leg.wtRise ? "1" : "0"} onChange={(v) => u({ wtRise: v === "1" })} options={[["1", "Rises"], ["0", "Falls"]]} />
              <span className="sub">by</span>
              <input type="number" step="0.5" value={leg.wtVal} onChange={(e) => u({ wtVal: e.target.value })} title="move" />
              <Basis v={leg.wtBasis} on={(x) => u({ wtBasis: x })} />
            </span>}
          </div>
        </div>
      </div>
    </div>
  );
}
