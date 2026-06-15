# EOD → Intraday Port Spec (source of truth)

Goal: the intraday Rust engine must mirror the EOD (algotest) software's logic
**exactly**, computed on 1-minute bars instead of EOD bars. EOD reference repo:
`/home/aff34/Downloads/Algo_Test_Software` (Python). Every rule below has a
file:line cite into that repo.

Intraday adaptation rule: wherever EOD reads a price "at entry_date close" or
"day High/Low", the intraday engine reads the **minute bar at the entry/exit
minute**, and High/Low extremes scan **minute bars over the holding window**.
Everything else (arithmetic, rounding, tie-breaks, sign conventions) is identical.

---

## 1. STRIKE SELECTION  (EOD: base.py, generic_algotest_engine.py)

Strike interval (fixed table, base.py:1492-1508): NIFTY 50, BANKNIFTY 100,
FINNIFTY 50, MIDCPNIFTY 25, SENSEX 100, BANKEX 100, default 50.

ATM (base.py:1454): `atm = round(spot/interval)*interval` with **banker's
rounding** (round-half-to-even — Python round()).

ITM/OTM N (base.py:1467-1488): CE ITM = atm − N*int, CE OTM = atm + N*int;
PE ITM = atm + N*int, PE OTM = atm − N*int.

CLOSEST_PREMIUM (base.py:3292-3344): min |prem−target|; tie → CE max(strike),
PE min(strike). Premium = Close column at entry_date (intraday: entry-minute close).

PREMIUM_RANGE (base.py:3217-3289): keep min≤prem≤max; sort by (|max−prem|,
|strike−atm|, CE:−strike / PE:+strike); take first.

PREMIUM_GTE (gae.py:1072-1103): keep prem≥v; sort (|prem−v|, |strike−atm|, CE:−strike/PE:+strike).
PREMIUM_LTE (gae.py:1106-1135): keep prem≤v; sort (|prem−v|, |strike−atm|, …).

STRADDLE_WIDTH (gae.py:1138-1175): atm; straddle=ce_atm+pe_atm; shift=mult*straddle;
raw = atm ± shift (dir); final = round(raw/int)*int.

PCT_OF_ATM (gae.py:1202-1236): shift=spot*|pct|/100; OTM+CE/ITM+PE → spot+shift;
OTM+PE/ITM+CE → spot−shift; ATM → spot; snap round(raw/int)*int.

ATM_STRADDLE_PREMIUM_% (gae.py:1239-1269): target=(pct/100)*(ce_atm+pe_atm) then CLOSEST_PREMIUM.

SYNTHETIC_FUTURE (gae.py:1178-1200): strike with min |ce−pe|; fallback ATM.

BUFFER strike (gae.py:956-1009): after base strike, buffer_val=base*(pct/100) (or points);
CE shifts UP snapped via ceil, PE shifts DOWN snapped via floor.

SPOT ADJUSTMENT pre-strike (base.py:642-674): mode0 none; 1 rise spot*(1+v/100);
2 fall spot*(1−v/100); 3 either→spot; 4 spot+v points. Applied BEFORE strike calc.

FRESH vs FIXED re-selection:
- Initial entry: always fresh (_resolve_strike).
- Rollover (gae.py:4866-4883): mode 'fixed' reuses first-trade strike per (segment,leg);
  'fresh' re-resolves each cycle. Default 'fresh'.
- Re-entry after SL/target (gae.py:2044-2051): ALWAYS fresh (re-resolve at re-entry spot).

---

## 2. ENTRY / EXIT / EXPIRY / FILTER / FIXED-ENTRY

DTE = **trading days** (base.py:1269-1327). DTE 0 = expiry day itself (or last
trading day ≤ expiry if holiday). DTE N = N trading days strictly before expiry
(count back over trading calendar; holidays are implicit gaps). Not enough days → no trade.

Expiry selection (base.py:3081-3135): expiry CSV rows (Prev|Current|Next),
find row Prev ≤ entry ≤ Current. WEEKLY/MONTHLY → Current; NEXT_* → Next.
Holiday shifts are pre-baked into the CSV.

Next-expiry anchor (gae.py:3647-3661): for all-next legs, entry anchors to CURRENT
expiry, exit anchors to NEXT expiry.

Filter gates the **entry date** (gae.py:3788, gml.py:617-627). Segments [start,end];
entry allowed iff inside a segment (bisect). No native weekday filter in EOD.

FIXED ENTRY (gae.py:3826-4049) — segment-chain, NOT one-trade-per-date:
for each segment [seg_start,seg_end]: current_entry = first trading day ≥ seg_start;
loop: target_expiry = first expiry ≥ current_entry; if rollover & days_to_target ≤
min_days → next expiry; exit = target_expiry − exit_dte; skip 0-day (advance expiry
while exit ≤ entry); clamp exit to last trading day in segment (then stop);
emit (entry,exit,expiry); if clamped or rollover off → break; else current_entry =
exit (same-day re-entry). entry_dte ignored for the first entry.

---

## 3. SL / TARGET / TRAIL / BUFFER / UNDERLYING / RE-ENTRY  (gae.py)

Basis: 'pct' (% entry premium), 'points', 'underlying_pts', 'underlying_pct'.

SL (gae.py:2630-2648): SELL adverse = current−entry (prem up); BUY adverse = entry−current.
pct: adverse/entry*100 ≥ v. points: adverse ≥ v. underlying: spot adverse ≥ v
(CE: SELL adverse on spot rise / PE: SELL adverse on spot fall; reverse for BUY).
Fill = current price (with slippage).

TARGET (gae.py:2650-2662): favorable = −adverse; triggers favorable ≥ v. Fill = current price.

TRAIL (gae.py:2456-2506, 2664-2697): X=trigger, Y=move (pct→ *entry/100). best_prem
tracks extreme; new_triggers = floor(favorable/X); each step locks SL by Y toward price.
SELL exit when current ≥ sl_level; BUY when current ≤ sl_level.

SL-BUFFER (gae.py:2353-2392, 2699-2778): sl_price = entry*(1±bufv/100) or entry±bufv.
GAP: SELL day_open>sl_price → fill=min(day_open*(1+bpct/100), day_high), tag GAP;
BUY day_open<sl_price → fill=max(day_open*(1−bpct/100), day_low). INTRADAY: open on
safe side but high/low crosses sl_price → fill=sl_price.

RE-ENTRY modes (gae.py:1454-1525, 1768-1884, 1973-2002): RE_ASAP (same bar/next,
fresh), RE_ASAP_REV (reverse side), RE_MOMENTUM (wait until price re-crosses trigger
level), RE_MOMENTUM_REV, LAZY_LEG (enter a different configured leg). Budgets counted
separately for SL vs target (max counts). Re-entry strike always fresh.

---

## 4. ROLLOVER / SPOT-ADJ / OVERALL / SQUARE-OFF  (engine_rust.py, gae.py)

Rollover (engine_rust.py:1080-1200): trading-day gap = searchsorted(cal,expiry,right)
− searchsorted(cal,entry,right); if toggle & gap ≤ min_days → use next expiry. Strike
fresh per cycle unless fixed mode. Same-day re-entry chains within segment until clamp.
Index label base / baseR / baseR2… per roll (gml.py:121-126).

Spot adjustment (engine_rust.py:292-345): targets rise=entry*(1+pct/100) (or +pts),
fall=entry*(1−pct/100). Scan days (entry, exit]; first breach → exit whole trade that
day; same-day fresh re-entry keeping ORIGINAL scheduled exit; cascade up to 8 levels.
NIFTY vs Midcap: earliest breach wins (engine_rust.py:2622-2634).

Overall SL/Target (gae.py:2831-3184): combined live P&L = Σ leg P&L (rupees,
qty*lot_size). Thresholds: total_premium_pct = Σ(entry*lots*lot)*v/100; points = v*total_qty;
fixed ₹ = v; underlying_pts/pct = spot move. Exit ALL legs on breach (reason
OVERALL_SL/TARGET); per-leg exits that fired earlier are preserved.

Square-off PARTIAL vs COMPLETE (gae.py:2415-2430, 2793-2820): PARTIAL = each leg exits
independently (others continue; re-entry per-leg). COMPLETE = first trigger exits ALL
legs same day (non-trigger legs get COMPLETE_STOP_LOSS / COMPLETE_TARGET; re-entry whole strategy).

---

## 5. TRADESHEET + CALCULATIONS  (base.py, optimizer/excel_builder.py, metrics.py)

P&L (per leg, **points**, no qty mult in the leg P&L column): BUY = exit−entry,
SELL = entry−exit (CE/PE/FUT same). Slippage: entry/exit price ± price*slip%/100.
Net P&L (trade) = Σ leg P&L. % P&L = Net P&L / **entry spot of first leg** *100.

MAE/MFE (excel_builder.py:179-220), % of entry premium, **entry-day bar included**:
bullish (CE BUY/PE SELL/FUT BUY): MAE=(low−entry)/entry*100, MFE=(high−entry)/entry*100;
bearish (CE SELL/PE BUY/FUT SELL): MAE=(entry−high)/entry*100, MFE=(entry−low)/entry*100.
Net MAE1 = Σbullish MAE + Σbearish MFE; Net MAE2 = Σbullish MFE + Σbearish MAE;
Final MAE = min(MAE1,MAE2). Round 4dp. (SL-adverse cap: for SL/SLB exits the adverse
extreme is capped at the stop fill — see EOD mae-sl-adverse-cap.)

NAV (excel_builder.py:403-417): start 100; cumulative_i = cumulative_{i-1}*(1+%P&L_i/100);
peak_i = max(peak_{i-1}, cumulative_i).

Drawdown (base.py:927-933): DD = cumulative − peak; %DD = DD/peak*100; maxDD% = min %DD.

Live DD (excel_builder.py:426-444): lowest_nav = round(prev_cum*(1+FinalMAE/100)*100)/100;
Actual Live DD = round((lowest_nav/prev_peak − 1)*10000)/100. **prev_peak = peak BEFORE
this trade** (100 for first trade) — anchored-to-previous rule.

Summary (base.py:944-1112): win%=wins/n*100; avg win/loss; expectancy =
(avgWin%/|avgLoss%|)*(win%/100) − (loss%/100); profit_factor = grossProfit/grossLoss
(999.99 if no loss); reward:risk = |avgWin|/|avgLoss|; CAGR = 100*((nav/100)^(1/years)−1),
years = max(days/365, 0.01); CAR/MDD = (CAGR/100)/|maxDD%|; max win/loss streak
(breakeven resets both).

Canonical order (excel_builder.py:499-505): sort by Entry Date, then Trade ID, then Leg.
Order-dependent metrics (NAV, DD, live DD, outliers) MUST use this order.

Rounding: P&L 2dp, %/MAE/MFE/liveDD 4dp internal, CAGR 2dp, CAR/MDD 4dp.

---

## PORT STATUS (update as features land)
- [x] Strike selection: banker's ATM, value-based ITM/OTM, straddle/pct snap, CLOSEST_PREMIUM tie, SyntheticFuture, buffer strike, strike-gap
- [x] Next-expiry anchor (entry→current, exit→next)
- [x] SL/target/trail + underlying basis + SL-with-buffer + breakeven
- [x] Re-entry modes (ASAP / ASAP_REV / MOMENTUM / MOMENTUM_REV / LAZY) + separate SL vs target budgets
- [x] Spot adjustment re-entry + cascade (×8); main-index breach. (Midcap earliest-wins: still TODO — needs separate midcap spot-adj config)
- [x] Overall SL/target (points + premium% + underlying basis) + square-off PARTIAL/COMPLETE
- [x] Calculations: points-only P&L, %/NAV/DD/liveDD prev-peak, MAE-MFE pairing, expectancy/CAGR/PF/RR exact
- [x] Tradesheet columns (CE/PE/Spot P&L, Net MAE 1/2) + canonical order + outlier metrics
- [~] DTE trading-day semantics: matches; expiry derived from data calendar (not Prev|Cur|Next CSV) — equivalent on clean data
- [~] Fixed entry: one-trade-per-uploaded-date (matches UI). TODO: EOD date-RANGE segment + rollover chain variant
- [x] Rollover: min-days roll (chained, entry fixed) + R/R2 index labels in Excel/JSON
- [ ] Remaining niche: fixed/fresh-strike-across-rolls (N/A in 1-trade-per-cycle model), date-RANGE fixed-entry segments (UI uploads discrete dates), Midcap spot-adj earliest-wins (needs separate config), LAZY-leg as distinct nested leg (currently same-leg fresh)
