// AlgoTest-style leg builder: configure a draft leg, then "+ ADD LEG" appends it.
import React from "react";
import { Plus } from "lucide-react";
import { EXPIRIES, STRIKE_GAPS } from "../lib/constants";
import { Seg, Toggle } from "./ui";
import StrikeCriteria from "./StrikeCriteria";

export default function LegBuilder({ draft, set, onAdd, count }) {
  const seg = draft.segment || "Options";
  const isOpt = seg === "Options";
  return (
    <div className="card leg-builder">
      <div className="lb-title"><span className="section-heading" style={{ margin: 0 }}>Leg Builder</span><span className="sub">{count}/12 legs</span></div>
      <div className="lb-row">
        <div className="fld"><span className="field-label">Select segments</span>
          <Seg value={seg} onChange={(v) => set({ segment: v })} options={[["Options", "Options"], ["Futures", "Futures"]]} />
        </div>
        <div className="fld"><span className="field-label">Total Lot</span><input type="number" min="1" value={draft.lots} onChange={(e) => set({ lots: e.target.value })} style={{ width: 66 }} /></div>
        <div className="fld"><span className="field-label">Position</span><Seg cls2="bs" value={draft.side} onChange={(v) => set({ side: v })} options={[["Buy", "BUY"], ["Sell", "SELL"]]} /></div>
        {isOpt && <div className="fld"><span className="field-label">Option Type</span><Seg value={draft.opt} onChange={(v) => set({ opt: v })} options={[["Ce", "Call"], ["Pe", "Put"]]} /></div>}
        <div className="fld"><span className="field-label">Expiry</span>
          <select value={draft.expiry} onChange={(e) => set({ expiry: e.target.value })}>{EXPIRIES.map(([v, t]) => <option key={v} value={v}>{t}</option>)}</select>
        </div>
      </div>
      <div className="lb-row">
        {isOpt ? (<>
          <div className="fld"><span className="field-label">Strike Criteria</span><StrikeCriteria leg={draft} u={set} /></div>
          <div className="fld"><span className="field-label">Strike Gap</span>
            <select value={draft.strikeGap} onChange={(e) => set({ strikeGap: Number(e.target.value) })} style={{ width: 90 }}>{STRIKE_GAPS.map(([v, t]) => <option key={v} value={v}>{t}</option>)}</select>
          </div>
        </>) : (<>
          <Toggle on={!!draft.ulHypo} set={(v) => set({ ulHypo: v })} label="Hypothetical (rollover cost)" />
          {draft.ulHypo && <div className="fld"><span className="field-label">Cost %/mo</span><input type="number" step="0.1" value={draft.ulCost} onChange={(e) => set({ ulCost: e.target.value })} style={{ width: 80 }} /></div>}
          <span className="sub">priced from {seg === "Futures" ? "index futures" : "NIFTYMIDCAP100"}</span>
        </>)}
        <button className="add lb-add" onClick={onAdd} disabled={count >= 12}><Plus size={15} /> ADD LEG</button>
      </div>
    </div>
  );
}
