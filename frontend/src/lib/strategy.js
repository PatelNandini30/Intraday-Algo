// Pure functions that translate the UI state into the backend Strategy payload
// and build download filenames. No React here.
import { toMin } from "./format";

export const strikeTypeJSON = (t) => {
  if (t === "ATM") return "Atm";
  const [k, n] = t.split(" ");
  return k === "OTM" ? { Otm: Number(n) } : { Itm: Number(n) };
};

export function buildStrike(l) {
  switch (l.criteria) {
    case "strike_type": {
      if (l.strikeType === "ATM") return "Atm";
      const [k, n] = l.strikeType.split(" ");
      return k === "OTM" ? { Otm: Number(n) } : { Itm: Number(n) };
    }
    case "delta": return { Delta: { target: Number(l.delta) } };
    case "closest_premium": return { ClosestPremium: Number(l.premium) };
    case "premium_gte": return { PremiumGte: Number(l.premium) };
    case "premium_lte": return { PremiumLte: Number(l.premium) };
    case "premium_range": return { PremiumRange: { lower: Number(l.lower), upper: Number(l.upper) } };
    case "straddle_width": return { StraddleWidth: { mult: Number(l.mult), dir: Number(l.dir) } };
    case "pct_of_atm": return { PctOfAtm: { pct: Number(l.pct), dir: Number(l.dir) } };
    case "atm_straddle_prem_pct": return { AtmStraddlePremPct: Number(l.pct) };
    case "synthetic_future": return "SyntheticFuture";
    default: return "Atm";
  }
}

export function buildStrategy(s) {
  // Intraday/BTST ignore DTE — only the time-of-day matters (entry & exit resolve
  // to the same / next trading day). Positional keeps the DTE schedule.
  const dteZero = s.tradeType !== "Positional";
  const entry = { days_before_expiry: dteZero ? 0 : Number(s.entryDte), minute_of_day: toMin(s.entryTime) };
  const exit = { days_before_expiry: dteZero ? 0 : Number(s.exitDte), minute_of_day: toMin(s.exitTime) };
  const legs = s.legs.map((l) => ({
    segment: l.segment || "Options",
    ul_hypothetical: (l.segment && l.segment !== "Options") ? !!l.ulHypo : false,
    ul_cost: (l.segment && l.segment !== "Options" && l.ulHypo) ? Number(l.ulCost) || 0 : 0,
    opt_type: l.opt, side: l.side, lots: Number(l.lots), expiry: l.expiry, strike: buildStrike(l), entry, exit,
    stop: {
      sl: l.slOn ? { basis: l.slBasis, value: Number(l.slVal) } : null,
      target: l.tgtOn ? { basis: l.tgtBasis, value: Number(l.tgtVal) } : null,
      trail: l.trOn ? { basis: l.trBasis, trigger: Number(l.trTrigger), trail: Number(l.trTrail) } : null,
      sl_buffer: l.slbOn ? { basis: l.slbBasis, value: Number(l.slbVal), buffer_pct: Number(l.slbBuf) } : null,
      breakeven: l.beOn ? { basis: l.beBasis, trigger: Number(l.beVal) } : null,
    },
    re_entry: (l.reOn || l.reTgtOn) ? {
      fresh: l.reFresh,
      sl_count: l.reOn ? Number(l.reSlCount) : 0,
      sl_mode: l.reMode,
      target_count: l.reTgtOn ? Number(l.reTgtCount) : 0,
      target_mode: l.reTgtMode,
      ...((l.reMode === "Lazy" || l.reTgtMode === "Lazy") ? {
        lazy_opt: l.lazyOpt, lazy_side: l.lazySide, lazy_strike: strikeTypeJSON(l.lazyStrike),
      } : {}),
    } : null,
    strike_gap: Number(l.strikeGap) || 0,
    strike_buffer: l.bufOn ? { pct: Number(l.bufPct) } : null,
    wait_trade: l.wtOn ? { basis: l.wtBasis, value: Number(l.wtVal), rise: !!l.wtRise } : null,
  }));
  const overall = (s.ovSlOn || s.ovTgtOn) ? {
    sl: s.ovSlOn ? { basis: s.ovBasis, value: Number(s.ovSlVal) } : null,
    target: s.ovTgtOn ? { basis: s.ovBasis, value: Number(s.ovTgtVal) } : null,
  } : null;
  const fixed = s.fixedDates || [];
  const ranges = s.fixedRanges || [];
  // Weekday filter (1=Mon..5=Fri): only sent when the user has narrowed the set,
  // otherwise an empty list = no weekday restriction. Applies to all trade types.
  const allDays = s.weekdays || [];
  const onDays = allDays.filter((d) => d.on).map((d) => d.n);
  const weekdaysRestricted = allDays.length > 0 && onDays.length < allDays.length;
  // When patches (ranges) are present they drive entry via `segments`; the
  // allow-list must stay empty so it doesn't also gate the in-patch re-entries.
  const filter = (fixed.length || ranges.length || weekdaysRestricted)
    ? { weekdays: weekdaysRestricted ? onDays : [], allow_dates: ranges.length ? [] : fixed, block_dates: [], segments: ranges }
    : null;
  const spot_adjust = s.saOn ? {
    dir: s.saDir, basis: s.saBasis, value: Number(s.saVal), reentry: !!s.saReentry,
    max_reentries: (s.saReentry && s.saMaxRe !== "unlimited") ? Number(s.saMaxRe) : null,
  } : null;
  return {
    symbol: s.symbol, lot_size: Number(s.lotSize), slippage_pct: Number(s.slippage),
    overall, filter, spot_adjust, rollover_min_days: null,
    // Rollover is a positional-only concept; force it off for Intraday/BTST.
    rollover_reentry: s.tradeType === "Positional" && !!s.rollOn,
    rollover_strike_mode: s.rollStrike, square_off: s.squareOff,
    trade_type: s.tradeType,
    // Delayed Restart (AlgoTest): opt-in — off = exit the overnight leg at the
    // leg's normal exit minute; on = exit at the configured restart minute.
    btst_restart_min: s.tradeType === "Btst" && s.btstRestartOn && s.btstRestart ? toMin(s.btstRestart) : null,
    // Synchronized weekly roll for mixed weekly+monthly (positional only).
    sync_weekly_roll: s.tradeType === "Positional" && !!s.syncWeeklyRoll,
    monthly_expiry_shift: s.monthlyExpiryShift !== false,
    legs,
  };
}

// Build a download filename from the payload settings, mirroring the EOD app's
// buildExcelFileName: {SYMBOL}_<per-leg POS_OPT_STRIKE_EXPIRY[_SL]>
// [_MIDCAP leg]_T{entryDte}_T{exitDte}[_Spot_Adjustment_..][_Midcap_Spot_Adjustment_..].
export function buildExcelFileName(s, ext = "xlsx") {
  if (!s) return `backtest.${ext}`;
  const fmt = (v) => {
    const n = Number(v);
    return Number.isInteger(n) ? String(n) : parseFloat(n.toFixed(2)).toString();
  };
  const unitPct = (basis) => (String(basis || "Pct").includes("Pct") ? "PCT" : "PTS");
  const slUnit = (basis) => (String(basis || "Pct") === "Pct" ? "%" : "PTS");
  const dirTag = (d) => {
    const x = String(d || "rise").toLowerCase();
    return x === "both" ? "BOTH" : x === "fall" ? "FALL" : "RISE";
  };
  const parts = [s.symbol || "backtest"];
  (s.legs || []).forEach((leg) => {
    if (leg.segment && leg.segment !== "Options") {
      parts.push(String(leg.side || "Sell").toUpperCase(), "FUT");
      const exp = String(leg.expiry || "").toUpperCase().replace(/_/g, "");
      if (exp) parts.push(exp);
      return;
    }
    parts.push(String(leg.side || "Sell").toUpperCase());
    const opt = leg.opt === "Ce" ? "CE" : leg.opt === "Pe" ? "PE" : String(leg.opt || "").toUpperCase();
    if (opt) parts.push(opt);
    switch (leg.criteria) {
      case "pct_of_atm": {
        const above = Number(leg.dir) > 0;
        const moneyness = opt === "CE" ? (above ? "OTM" : "ITM") : (above ? "ITM" : "OTM");
        parts.push(`ATM_${fmt(leg.pct)}PCT_${moneyness}`);
        break;
      }
      case "delta": parts.push(`DELTA_${fmt(leg.delta)}`); break;
      case "atm_straddle_prem_pct": parts.push("STRADDLE"); break;
      case "closest_premium": parts.push(`CP_${fmt(leg.premium)}`); break;
      case "premium_gte": parts.push(`PGTE_${fmt(leg.premium)}`); break;
      case "premium_lte": parts.push(`PLTE_${fmt(leg.premium)}`); break;
      case "premium_range": parts.push(`PR_${fmt(leg.lower)}_${fmt(leg.upper)}`); break;
      case "straddle_width": parts.push(`SW_${fmt(leg.mult)}`); break;
      case "synthetic_future": parts.push("SYNFUT"); break;
      default: parts.push(String(leg.strikeType || "ATM").toUpperCase().replace(/\s+/g, ""));
    }
    const exp = String(leg.expiry || "").toUpperCase().replace(/_/g, "");
    if (exp) parts.push(exp);
    if (leg.slbOn && Number(leg.slbVal) > 0) {
      parts.push(`SL_${fmt(leg.slbVal)}${slUnit(leg.slbBasis)}_Buffer_${fmt(leg.slbBuf)}%`);
    } else if (leg.slOn && Number(leg.slVal) > 0) {
      parts.push(`SL_${fmt(leg.slVal)}${slUnit(leg.slBasis)}`);
    }
    if (leg.tgtOn && Number(leg.tgtVal) > 0) {
      parts.push(`TGT_${fmt(leg.tgtVal)}${slUnit(leg.tgtBasis)}`);
    }
  });
  if (s.mcOn) {
    parts.push(String(s.mcPos || "Sell").toUpperCase());
    const sym = String(s.mcSymbol || "NIFTYMIDCAP100").toUpperCase().replace("NIFTY", "") || "MIDCAP100";
    parts.push(sym, String(s.mcMode || "spot").toLowerCase() === "hypothetical" ? "Hypothetical_Future" : "Spot");
  }
  // Trade type tag; DTE tags only meaningful for positional.
  if (s.tradeType && s.tradeType !== "Positional") parts.push(s.tradeType.toUpperCase());
  else {
    if (s.entryDte != null && s.entryDte !== "") parts.push(`T${s.entryDte}`);
    if (s.exitDte != null && s.exitDte !== "") parts.push(`T${s.exitDte}`);
  }
  if (s.saOn) parts.push(`Spot_Adjustment_${dirTag(s.saDir)}_${fmt(s.saVal)}${unitPct(s.saBasis)}`);
  if (s.mcOn && s.msaOn) parts.push(`Midcap_Spot_Adjustment_${dirTag(s.msaDir)}_${fmt(s.msaVal)}${unitPct(s.msaBasis)}`);
  const name = parts.join("_").replace(/[^A-Za-z0-9%._-]/g, "");
  return `${name}.${ext}`;
}
