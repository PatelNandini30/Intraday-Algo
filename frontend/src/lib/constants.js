// Static option catalogs + the strategy defaults / leg factory.
export const INDEXES = ["NIFTY", "MIDCPNIFTY", "BANKNIFTY", "FINNIFTY"];
export const EXPIRIES = [["Weekly", "Weekly"], ["NextWeekly", "Next Weekly"], ["Monthly", "Monthly"], ["NextMonthly", "Next Monthly"]];
// AlgoTest strike-gap options (StrikeIntervalSelect): 50 / 100.
export const STRIKE_GAPS = [[50, "50"], [100, "100"]];
export const CRITERIA = [
  ["strike_type", "Strike Type"], ["delta", "Delta"], ["closest_premium", "Closest Premium"],
  ["premium_gte", "Premium ≥"], ["premium_lte", "Premium ≤"], ["premium_range", "Premium Range"],
  ["straddle_width", "Straddle Width"], ["pct_of_atm", "% of ATM"], ["atm_straddle_prem_pct", "ATM Straddle Premium %"],
  ["synthetic_future", "Synthetic Future"],
];
// AlgoTest trade types. Intraday = same-day entry+exit; BTST = enter today,
// exit next trading day; Positional = multi-day hold scheduled by DTE.
export const TRADE_TYPES = [["Intraday", "Intraday"], ["Btst", "BTST"], ["Positional", "Positional"]];
export const RE_MODES = [["Asap", "ASAP"], ["AsapRev", "ASAP Reverse"], ["Momentum", "Momentum"], ["MomentumRev", "Momentum Rev"], ["Lazy", "Lazy"]];

export const STRIKE_TYPES = (() => {
  const a = [];
  for (let i = 20; i >= 1; i--) a.push("ITM " + i);
  a.push("ATM");
  for (let i = 1; i <= 20; i++) a.push("OTM " + i);
  return a;
})();

export const newLeg = (opt = "Ce", side = "Sell") => ({
  segment: "Options", side, lots: 1, opt, expiry: "Weekly",
  criteria: "strike_type", strikeType: "ATM",
  premium: 50, lower: 30, upper: 100, mult: 0.5, dir: 1, pct: 2, delta: 0.3,
  wtOn: false, wtBasis: "Pct", wtVal: 20, wtRise: true,
  slOn: false, slBasis: "Pct", slVal: 30,
  tgtOn: false, tgtBasis: "Pct", tgtVal: 40,
  trOn: false, trBasis: "Pct", trTrigger: 20, trTrail: 10,
  slbOn: false, slbBasis: "Pct", slbVal: 30, slbBuf: 1,
  beOn: false, beBasis: "Pct", beVal: 20,
  reOn: false, reSlCount: 1, reMode: "Asap", reFresh: true,
  reTgtOn: false, reTgtCount: 1, reTgtMode: "Asap",
  lazyOpt: "Pe", lazySide: "Buy", lazyStrike: "ATM",
  strikeGap: 50, bufOn: false, bufPct: 0,
  ulHypo: false, ulCost: 1.0,
});

export const DEFAULT = {
  symbol: "NIFTY", lotSize: 65, slippage: 0, fromDate: "2025-01-01", toDate: "2026-02-06",
  tradeType: "Positional", btstRestartOn: false, btstRestart: "09:16",
  entryDte: 1, exitDte: 0, entryTime: "09:20", exitTime: "15:15",
  weekdays: [{ n: 1, label: "Mon", on: true }, { n: 2, label: "Tue", on: true }, { n: 3, label: "Wed", on: true }, { n: 4, label: "Thu", on: true }, { n: 5, label: "Fri", on: true }],
  ovSlOn: false, ovTgtOn: false, ovBasis: "PremiumPct", ovSlVal: 30, ovTgtVal: 50,
  mcOn: false, mcSymbol: "NIFTYMIDCAP100", mcMode: "hypothetical", mcPos: "Sell", mcCost: 1.0,
  optObjective: "TotalPnlPct", optMethod: "exhaustive", optSampleN: 200, optSeed: 42,
  optCfg: { entry_dte: { on: true, min: 1, max: 5, step: 1 } },
  saOn: false, saDir: "Both", saBasis: "Pct", saVal: 1, saReentry: false, saMaxRe: "unlimited",
  msaOn: false, msaDir: "Both", msaBasis: "Pct", msaVal: 1,
  rollOn: false, rollStrike: "Fresh",
  syncWeeklyRoll: false, monthlyExpiryShift: true,
  squareOff: "Partial",
  fixedDates: [],
  fixedRanges: [],
  draft: newLeg("Ce", "Sell"),
  legs: [newLeg("Ce", "Sell")],
};
