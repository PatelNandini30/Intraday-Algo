# Intraday Options Backtester — Formulas & Logic Reference

## 1. Fixed-Point Convention, Encoding, and Session Model

**Fixed-point prices.** Every price (option premium, strike, spot/index level) is stored internally as an integer in **hundredths of a rupee/point** ("`x100`"): `Px_internal = round(Px_real * 100)`. All arithmetic (P&L, stop levels, slippage) is performed in this integer hundredths space, and results are divided by 100 to convert back to real points. Rounding to the nearest integer hundredth is applied at each conversion (`.round()`), not truncation.

**Option type / side encoding.** Each leg carries an option type (`CE` = call, `PE` = put) and a position side (`Buy` or `Sell`). "Bullish" legs (profit when the underlying **rises**) are exactly: **CE-Buy** and **PE-Sell**. "Bearish" legs (profit when the underlying **falls**) are: **CE-Sell** and **PE-Buy**. This bull/bear classification drives the Net-MAE cross-pairing (see §8) and the direction-of-adverse-move logic for underlying-basis stops (see §5).

**Session / bar conventions.** The trading session is fixed at **09:15–15:30** (`SESSION_START_MIN = 555` minutes from midnight, `SESSION_END_MIN = 930`). The number of 1-minute bars in a session is **375** (`BARS_PER_DAY = SESSION_END_MIN − SESSION_START_MIN`). A clock minute-of-day `m` maps to a zero-based session bar index via `bar = m − 555`, valid only for `555 ≤ m ≤ 930`; a minute outside that window has no valid bar (e.g. 09:00 = 540 is invalid; the boundary 15:30 = 930 is valid, mapping to bar 375, one past the last close-of-minute-bar index — used as the session-end marker). Example: 09:27 → minute 567 → bar 12.

Every priced bar is a **1-minute OHLCV candle**: open/high/low/close, all in hundredths.

## 2. Entry/Exit Day Selection (DTE) and Minute Selection

**Days-before-expiry ("DTE") → trading day.** Each leg's entry and exit timing (`TimingSpec`) is a pair: `days_before_expiry` (an integer DTE) and `minute_of_day` (a clock minute). The DTE is resolved to an actual **trading day** relative to a target expiry date, per the EOD convention:

- If `days_before_expiry == 0`: the trading day is the **most recent trading day on or before** the expiry date (this correctly handles expiries that fall on a holiday — only real trading days are used, i.e. count of days ≤ expiry, take the last one).
- If `days_before_expiry == k ≥ 1`: the trading day is the **k-th trading day strictly before** the expiry, 1-based (`k=1` = the trading day immediately preceding expiry).
- If there are not enough trading days in the data to satisfy the offset, resolution fails (`None`) and that cycle is skipped.

**Minute → bar.** The `minute_of_day` is converted to a session bar index via the session mapping above (§1). If the minute is outside 09:15–15:30 the leg cannot be scheduled.

**Overall flow per leg per cycle:** pick the DTE trading day for entry and for exit (independently, each measured from the leg's own **expiry anchor** — see §12 for the entry-anchor vs exit-anchor distinction on NEXT_WEEKLY/NEXT_MONTHLY legs), then pick the entry bar and exit bar from each `TimingSpec`'s `minute_of_day`. If the resolved exit trading day precedes the entry trading day, the leg is invalid for that cycle (skipped).

## 3. Fill Convention

All entries and scheduled (non-stop) exits fill at the **1-minute candle CLOSE** of the scheduled bar (AlgoTest convention) — i.e. the trade price is that bar's `close`. Intraday stop-loss/target/trailing-stop detection, by contrast, scans each bar's **High/Low** (not just close) to detect whether a level was breached during that minute (see §5). When a stop/target does trigger, the fill price is generally the **stop/target level itself** (not the bar close) — except for the SL-with-buffer and underlying-basis variants described below, which have their own fill rules.

## 4. Strike Selection Modes

For each strike-selection mode, the ATM reference is first computed:

**ATM value.** Given the strike interval (grid spacing) `I` for the option chain (either the leg's configured `strike_gap` override, or, if unset/zero, the smallest positive gap found between adjacent strikes in that chain — the "grid interval"), the ATM strike **value** is:
```
ATM = round_half_to_even(spot / I) * I
```
using banker's rounding (round-half-to-even, matching Python's `round()`), then **snapped to the nearest strike that actually exists** in the chain (nearest by absolute distance; ties broken toward the lower-indexed/first candidate in a left-to-right scan). If the interval cannot be derived (empty/degenerate grid), ATM falls back to the strike nearest to spot in the existing list.

Strike modes:

- **ATM** — target = ATM value, snapped to the grid.
- **OTM(n)** — n ladder steps out-of-the-money from ATM: for **CE**, target = `ATM + n*I` (higher strike, farther OTM for a call); for **PE**, target = `ATM − n*I` (lower strike).
- **ITM(n)** — n ladder steps in-the-money: for **CE**, target = `ATM − n*I`; for **PE**, target = `ATM + n*I`. All ladder targets are snapped to the nearest existing strike.
- **PctOfAtm{pct, dir}** — signed percentage offset from **spot** (not ATM): `raw = spot * (1 + dir*pct/100)` where `dir` is +1 (above spot) or −1 (below); if `I > 0`, `raw` is banker's-rounded to the nearest multiple of `I` before being snapped to the grid; otherwise it is simply rounded and snapped.
- **ClosestPremium(target)** — among all strikes in the option's chain at the entry bar, pick the strike whose premium is closest to `target` rupees: minimize `|premium − target*100|`; ties are broken by preferring the **higher** strike for CE and the **lower** strike for PE.
- **PremiumGte(target)** — restrict the chain to strikes with `premium ≥ target`, then pick the one closest to `target` (same nearest/ATM/CE-PE tie-break rule described next).
- **PremiumLte(target)** — restrict to `premium ≤ target`, pick closest to `target`.
- **PremiumRange{lower, upper}** — restrict to `lower ≤ premium ≤ upper`, then pick the strike closest to **`upper`** (not the midpoint).
  - For PremiumGte / PremiumLte / PremiumRange, the tie-break/selection rule (`pick_by_premium`) is: minimize `|premium − target|`; on a tie, minimize `|strike − ATM|`; on a further tie, CE prefers the **higher** strike, PE prefers the **lower** strike.
- **StraddleWidth{mult, dir}** — let `S = ATM_CE_premium + ATM_PE_premium` (the ATM straddle premium, in hundredths). Target strike value = `ATM ± mult*S*dir` (banker's-rounded to the grid interval if `I>0`, else plain rounding), then snapped to the nearest existing strike.
- **AtmStraddlePremPct(pct)** — target premium = `pct/100 * S` where `S` is the ATM straddle premium; then pick the strike whose premium is **closest** to that target premium (using the ClosestPremium tie-break rule: CE prefers higher strike, PE prefers lower, on ties).
- **SyntheticFuture** — pick the strike minimizing `|CE_premium − PE_premium|` (the strike where the synthetic future/put-call parity is tightest); ties broken by preferring the strike **closest to spot**.

**Strike buffer (post-selection shift).** If a leg has a `StrikeBuffer{pct}` configured, after the base strike is resolved by one of the modes above, it is shifted by `pct%` and re-snapped to the grid with **directional rounding**: `shifted = base * (1 + pct/100)`; for **CE** the shifted value is rounded **UP** (ceiling) to the nearest multiple of the interval; for **PE** it is rounded **DOWN** (floor); the result is then snapped to the nearest existing strike in the chain. If `pct == 0` or the interval is non-positive, the buffer is a no-op.

**Zero-contracts / illiquid strike shift.** After a target strike is resolved (by any mode), the engine checks whether that specific strike/option/expiry actually has a priced bar at the entry minute. If not (illiquid or missing), the engine **walks strike-by-strike toward the ATM strike** (in the direction from the target strike toward ATM) until it finds a strike that does have a tradeable bar at that minute, and uses that shifted strike and its close as the actual traded strike/entry price. If no tradeable strike is found before reaching ATM (inclusive), the leg fails to price for that cycle (returns `None`, causing the trade/cycle to be skipped as a data gap).

## 5. Stop Loss / Target / Trailing Stop

All bases:
- **Pct** — percent of the entry premium.
- **Points** — absolute premium points.
- **UnderlyingPts** — absolute underlying (spot) points.
- **UnderlyingPct** — percent of the entry spot.

**Amount conversion (premium bases):**
```
amount = round(entry_premium * value/100)     [Pct]
amount = round(value * 100)                   [Points]
```
(Underlying bases return 0 from this helper — they're handled on a separate spot-based path.)

**SL / Target level from entry premium, by side (premium bases):**
```
SL level     = entry_premium + amount   (Sell)   — a rising premium is a loss for a seller
SL level     = entry_premium − amount   (Buy)    — a falling premium is a loss for a buyer
Target level = entry_premium − amount   (Sell)
Target level = entry_premium + amount   (Buy)
```

**Detection (premium basis), scanning bar High/Low each minute (bars scanned start at `entry_bar+1`, i.e. the entry bar itself is excluded from stop/target detection):**
```
SL hit:     Sell → bar.high ≥ SL level ;  Buy → bar.low ≤ SL level
Target hit: Sell → bar.low  ≤ Target level ; Buy → bar.high ≥ Target level
```
On a hit, the fill price is the **level itself** (not the bar close), unless SL-with-buffer is configured (§6) or the basis is underlying (below).

**Underlying-basis SL/Target.** The threshold is computed once from the entry spot:
```
threshold = round(entry_spot * value/100)   [UnderlyingPct]
threshold = round(value * 100)              [UnderlyingPts]
```
Whether a **rise** in the underlying is adverse for the leg is: `adverse_on_rise = (CE & Sell) or (PE & Buy)` (i.e. bearish legs — a rise hurts a short call or a long put... more precisely: adverse on rise ⇔ (CE,Sell) or (PE,Buy)). Each bar's **spot** high/low (not the option's) is scanned:
```
SL hit (adverse_on_rise):     spot.high − entry_spot ≥ threshold
SL hit (not adverse_on_rise): entry_spot − spot.low  ≥ threshold
Target hit (adverse_on_rise):     entry_spot − spot.low ≥ threshold   (favorable = opposite of adverse)
Target hit (not adverse_on_rise): spot.high − entry_spot ≥ threshold
```
On an underlying-basis SL/target hit, the fill price is the **option's own bar close** at that minute (not a computed level), since the trigger is on the spot series but the exit is executed on the option.

**Trailing stop (TrailSpec: basis, trigger, trail).** The engine tracks the single most-favorable premium extreme seen so far ("best"): for a **Sell** leg, best = running minimum of bar lows (premium falling is favorable to a seller); for a **Buy** leg, best = running maximum of bar highs. Once armed:
```
trigger_amt = amount(basis, trigger)   [same conversion as above]
trail_amt   = amount(basis, trail)
favorable   = entry_premium − best   (Sell)  ;  best − entry_premium  (Buy)
armed when favorable ≥ trigger_amt
trail level = best + trail_amt   (Sell)   ;  best − trail_amt   (Buy)
```
Once armed and a level exists, a hit is: `bar.high ≥ level` (Sell) or `bar.low ≤ level` (Buy); on hit, fill = the trail level itself, exit reason = TrailingStop.

**Priority order each bar** (first match wins, scanned in this order): (1) Stop-loss (buffer variant, else underlying variant, else plain/breakeven variant) → (2) Trailing stop → (3) Target (premium or underlying). If none trigger over the whole holding window, the leg exits at the **scheduled** time/bar at that bar's close (`ExitReason::Time`).

## 6. SL + Buffer (Gap-Handling)

When a leg's stop-loss uses a **buffer** (`SlBuffer{basis, value, buffer_pct}`), the SL level is computed exactly as in §5, but the **fill** logic on each scanned bar differs to model gap risk, using that bar's **open, high, low**:

```
Sell leg:
  if bar.open > SL_level:                     # gapped past the stop at the open
      buffered_fill = round(open * (1 + buffer_pct/100))
      fill = min(buffered_fill, bar.high)      # capped at the bar's high
  elif bar.high ≥ SL_level:                    # crossed intraday, no gap
      fill = SL_level
  else: no hit

Buy leg:
  if bar.open < SL_level:                      # gapped past the stop at the open
      buffered_fill = round(open * (1 − buffer_pct/100))
      fill = max(buffered_fill, bar.low)        # capped at the bar's low
  elif bar.low ≤ SL_level:
      fill = SL_level
  else: no hit
```
In words: if the bar's open already gapped through the SL level, the fill is the open price adjusted by `buffer_pct%` in the adverse direction, clamped so it never exceeds the bar's high (Sell) / never goes below the bar's low (Buy) — i.e. the buffered fill can never be worse than the bar's own extreme. If instead the level is crossed intraday without an opening gap, the fill is simply the SL level (no buffer applied). This buffer variant takes priority over the underlying-basis and plain-SL variants when configured.

## 7. Breakeven Stop

A `BreakevenSpec{basis, trigger}` arms once the leg's premium moves favorably by at least `trigger` (converted via the same `amount()` formula as above, evaluated against the running "best" premium extreme). Concretely, each bar: `favorable = entry_premium − best` (Sell) or `best − entry_premium` (Buy); once `favorable ≥ trigger_amount`, breakeven is armed for the remainder of the trade. Once armed, the **effective plain SL level is replaced by the entry premium itself** (i.e. the stop is moved to lock in breakeven), and detection proceeds exactly as the plain premium-SL check (`bar.high ≥ entry_premium` for Sell, `bar.low ≤ entry_premium` for Buy). Breakeven is evaluated on the **plain** SL path only — it has no effect if the leg is configured with an SL-buffer or an underlying-basis SL, both of which take precedence in the scan order.

## 8. MAE / MFE

**Per-leg MAE/MFE (option legs), percent of entry spot.** Over the holding window, the engine excludes the entry bar (scanning strictly starts at `entry_bar+1` through `exit_bar`) and tracks the running maximum high and minimum low of the option's own price series. If the leg exited via **Stop-Loss**, the adverse extreme is **capped** at the actual exit fill: for a Sell leg, `high = min(running_max_high, exit_price)`; for a Buy leg, `low = max(running_min_low, exit_price)` — this prevents a spike that happened AFTER the SL fill (which the strategy never actually experienced) from inflating the adverse excursion. The formulas (percent of **entry spot**, not entry premium):
```
Sell: MAE% = (entry_premium − high) / entry_spot * 100
      MFE% = (entry_premium − low)  / entry_spot * 100
Buy:  MAE% = (low  − entry_premium) / entry_spot * 100
      MFE% = (high − entry_premium) / entry_spot * 100
```
If no bar data exists in the window, high/low default to the entry premium itself (MAE=MFE=0). If entry spot is zero, MAE=MFE=0.

**Underlying legs (Futures / Midcap100)** use an analogous formula but divide by the **entry price** of the underlying leg itself (not a separate spot series), scanning the underlying's own high/low series over the same excluded-entry-bar window:
```
Sell: MAE% = (entry − max_high)/entry * 100 ; MFE% = (entry − min_low)/entry * 100
Buy:  MAE% = (min_low − entry)/entry * 100  ; MFE% = (max_high − entry)/entry * 100
```

**Net MAE (cross-pairing across legs of one trade).** For a multi-leg trade (e.g. a straddle), the per-leg MAE%/MFE% are first summed by bull/bear classification (§1): `bull_mae`, `bull_mfe` = sums over bullish legs; `bear_mae`, `bear_mfe` = sums over bearish legs. Two candidate combined values are formed:
```
nm1 = bull_mae + bear_mfe
nm2 = bull_mfe + bear_mae
Final MAE (Net MAE) = min(nm1, nm2)
```
This reflects that in a straddle, one side's adverse move can partially offset the other side's favorable move, and the engine takes the **worse-case pairing** of the two possible cross combinations as the trade's realized worst excursion.

**Recompute after truncation.** Whenever a leg's exit is truncated earlier than its originally-priced window (by square-off-complete, spot-adjust, or filter-end — see below), the leg's MAE/MFE are **recomputed from scratch** over the new, shorter `[entry, exit]` window (same entry-bar-exclusion rule, same SL-adverse-cap rule applied only if the *new* exit reason is still StopLoss). This avoids leaving MAE/MFE computed against a stale, longer window whose extreme lies after the real (truncated) exit.

## 9. Re-Entry Logic (Per-Leg SL/Target Re-Entry)

A leg's `ReEntry` config gives separate **budgets and modes** for re-entering after a **stop-loss/trailing-stop** exit versus a **target** exit:
```
sl_budget, sl_mode = (sl_count if set, else legacy `max`), (sl_mode if set, else Asap)   — disabled if count==0
tgt_budget, tgt_mode = (target_count if set, else legacy `max`), (target_mode if set, else Asap) — disabled if count==0
```
`ReMode` variants: **Asap** (re-enter immediately, same side/opt/strike as original), **AsapRev** (re-enter reversed side immediately), **Momentum** (wait until price re-crosses the exit trigger level before re-entering, same side), **MomentumRev** (wait for re-cross, reversed side), **Lazy** (re-enter using an entirely separate configured leg — its own opt_type/side/strike override — approximated as nested within the same leg).

**"Fresh" vs "fixed" strike on re-entry.** If the re-entry config's `fresh` flag is true (default), each re-entry re-resolves the strike from scratch (fresh ATM/etc. computation at the new entry bar/spot). If `fresh` is false, the re-entry **reuses the exact strike** from the prior (initial or re-entered) fill of that leg.

**Same-day re-entry at same minute.** For **Asap/AsapRev/Lazy** modes, the re-entry opens at the **same bar the prior segment exited** (not the next bar) — as long as that exit bar is strictly before the scheduled square-off bar (to avoid spawning a zero-duration segment). For **Momentum/MomentumRev**, the engine scans forward minute-by-minute (starting at the next available minute after the exit) until it finds a bar whose High/Low band re-crosses the original exit price level (`bar.high ≥ level` and `bar.low ≤ level` simultaneously — i.e. the level lies within that bar's range), and re-enters there.

Each re-entry loop continues consuming its respective (SL or target) budget until exhausted, or the trade's scheduled exit boundary is reached, or momentum re-entry never re-crosses within the window (in which case the leg is done). Budgets are tracked and consumed independently per exit-reason type (an SL exit only consumes the SL budget; a target exit only consumes the target budget); a trailing-stop exit is treated as an SL-type exit for budget purposes.

**Whole-strategy intraday re-entry (`run_intraday` mode).** A simpler variant applies per intraday day: a single `max` re-entry count and `fresh` flag (no separate SL/target split); re-entry is always ASAP (same-minute), and continues until the count is exhausted or the exit lands at/after the scheduled square-off bar.

## 10. Spot Adjustment (Whole-Trade Exit on Underlying Breach)

A `SpotAdjust{dir, basis, value, reentry, max_reentries}` config on the strategy defines a whole-trade exit trigger based on the **underlying (NIFTY) index**, evaluated independent of any per-leg stop.

**Threshold / direction:**
```
amt = entry_spot * value/100          [basis = Pct or UnderlyingPct]
amt = value * 100                     [basis = Points or UnderlyingPts]
rise_level = entry_spot + amt
fall_level = entry_spot − amt
Rise:  breach when spot_close ≥ rise_level
Fall:  breach when spot_close ≤ fall_level
Both:  breach when spot_close ≥ rise_level OR spot_close ≤ fall_level
```
The scan uses each bar's **spot close** (not the option's), starting strictly after the entry bar, through the scheduled exit bar. The first bar where the condition holds is the breach bar; if none breach, the trade runs to its normal scheduled exit.

**Effect of a breach.** Every leg still open (still exiting at the scheduled Time) is **truncated** to the breach bar: its exit day/bar are moved to the breach point, its exit price becomes that bar's option close (with slippage applied), P&L is recomputed, exit reason is set to `SpotAdjust`, and MAE/MFE are recomputed over the new (shorter) window.

**Re-entry after spot-adjust exit.** If `reentry` is true, the whole trade **re-enters fresh at the exact same minute** it was just adjusted out (not the next bar), re-resolving all legs' strikes fresh, and the position is carried forward toward the **original scheduled exit boundary** of the cycle (or, under rollover-reentry, toward the rolled boundary). This creates a chain of re-entry "segments": segment 0 is the original entry, segment 1, 2, … are successive re-entries, each tagged with its own segment index (each segment becomes its own compounding NAV node in analytics — see §17). The chain continues, cascading through repeated breaches, until: the segment count reaches `max_reentries` (default unlimited, capped at a hard safety guard of 5000), or the position reaches/passes the scheduled exit boundary (in which case the last segment exits at Time/Rollover as appropriate), or a data gap makes the next segment unpriceable at that exact minute (in which case the engine advances minute-by-minute — without counting it as a used re-entry — until a priceable minute is found, to avoid leaving a hole in the position).

## 11. Midcap Cross-Index Spot Adjustment

Independent of the NIFTY spot adjustment above, the strategy may also carry a **separate** Midcap-index spot-adjustment config (`AuxStores.midcap_spot_adjust`), evaluated on the **Midcap-100 index series** (its own entry spot, its own direction/basis/value) rather than the NIFTY index. Both configs, if present, are evaluated over the same holding window; whichever breaches **earlier** wins and truncates the whole trade (ties are broken in favor of the NIFTY breach, i.e. `nifty_trigger ≤ midcap_trigger` wins): the resulting exit reason is tagged `SpotAdjust` (NIFTY won) or `MidcapSpotAdjust` (Midcap won) accordingly. If a `reentry` flag is set on **either** config, spot-adjust re-entry chaining is enabled, using the **maximum** of the two configs' `max_reentries` as the effective depth budget (capped at 5000). Each cascade segment independently re-evaluates both the NIFTY and Midcap breach conditions from its own new entry point, again taking the earliest of the two.

The Midcap-overlay module (`overlay.rs`) additionally supports its **own, separate** spot-adjustment purely for the overlay's hypothetical Midcap leg (truncating only the overlay leg's exit early on a Midcap breach, leaving the underlying NIFTY trade's own exit untouched) — see §18.

## 12. Rollover

**`rollover_min_days` (auto-roll near expiry).** If set, after the exit-anchor expiry is chosen for a leg, the engine checks whether the entry day (computed from the ORIGINAL expiry's DTE) is within `rollover_min_days` calendar days of that expiry. If so, it rolls the contract forward to the **next expiry of the same type** and repeats the check (up to 12 rolls), incrementing a roll counter each time (used for the "R"/"R2" index label suffix in reporting). This effectively avoids trading contracts about to expire when the fixed DTE schedule would land too close to expiry.

**`rollover_reentry` (continuous roll across consecutive expiries).** When enabled, the backtest iterates over every consecutive pair of expiries `(E_k, E_k+1)` in the leg's expiry cycle and, for each pair: entry day = `entry DTE` before `E_k`; exit day = `exit DTE` before `E_k+1`; the **contract actually held is `E_k+1`'s** (not `E_k`'s) — i.e. the position is opened using the entry-day timing anchored to `E_k` but immediately trades the **next** contract, and is carried through to just before `E_k+1`'s own DTE-scheduled exit, at which point the position "rolls" into the next pair. The scheduled (Time) exit of each cycle in this chain is **relabelled `Rollover`** rather than `Time`, signaling a roll boundary rather than a true trade close. When a new cycle's entry day coincides with the prior cycle's exit day, the new position opens at the **exact same minute** the prior one exited (continuous holding, no gap).

**`rollover_strike_mode`: Fresh vs Fixed.** Governs strike behavior across rolled trades (both the `rollover_min_days` auto-roll and the segment/rollover-reentry chains): **Fresh** (default) re-resolves the strike selection mode from scratch on every rolled trade (using that trade's own entry spot/chain); **Fixed** re-uses the **very first trade's** resolved strike for every subsequent rolled trade in the chain (cached per-leg for the life of the run).

## 13. NEXT_WEEKLY / NEXT_MONTHLY: Anchor vs Traded-Contract Expiry

Each leg's `ExpiryType` is one of Weekly, NextWeekly, Monthly, NextMonthly. Three distinct expiry concepts are involved:

- **Cycle anchor** — the base expiry being iterated (for Weekly/NextWeekly, every expiry in the calendar; for Monthly/NextMonthly, only the last-of-month "monthly" expiries).
- **Entry anchor** — the expiry the leg's ENTRY day is measured (DTE) against: for Weekly/Monthly this is the cycle itself; for NextWeekly/NextMonthly it is still the **current** (cycle) expiry — i.e. the entry timing anchors to the *current* cycle even though the position trades a later contract.
- **Exit anchor** — the expiry the leg's scheduled EXIT day is measured (DTE) against: Weekly → the cycle itself; Monthly → the cycle's monthly; NextWeekly → the **next** weekly strictly after the cycle; NextMonthly → the next monthly strictly after the cycle's monthly.
- **Traded contract expiry** — the actual option series priced: Weekly/Monthly trade the exit-anchor expiry itself. **NextWeekly/NextMonthly trade ONE further expiry of that type beyond the exit anchor** — so that at the scheduled exit (which lands at the exit-anchor's DTE), the contract being held (exit-anchor+1) still has roughly one more expiry cycle of remaining life. This is the *only* structural difference between Next* and plain Weekly/Monthly legs; all other logic (spot-adjust, re-entry, filters, overlay) keys off the entry/exit anchor dates, not the traded-contract expiry.

For the **intraday every-day mode** (`run_intraday`), the analogous nearest-expiry lookups are: Weekly → current weekly on/after the trading day; NextWeekly → the 1st weekly strictly after (n=1 in a 0-indexed "current, next, next-next…" sequence); Monthly → current monthly on/after; NextMonthly → the next monthly after that.

**Expiry classification.** An expiry is classified **Monthly** if it is the last expiry falling within its calendar month among all listed expiries (i.e., the following expiry, if any, is in a different month); all others are **Weekly**.

## 14. Entry Filter / Fixed-Entry Segments

An `EntryFilter` can restrict which days a trade may enter, via up to four independent, all-optional dimensions (a candidate day passes only if ALL configured dimensions allow it — empty dimensions place no restriction):

- **weekdays** — an allow-list of ISO weekday numbers (1=Monday…7=Sunday); if non-empty, the entry day's weekday must be in the list.
- **allow_dates** — an explicit allow-list of exact entry dates ("fixed entry" mode); if non-empty, only those dates may be entered, and (see below) this actually switches the whole backtest into a fixed-date-list mode rather than DTE scheduling.
- **block_dates** — an explicit block-list; any listed date is always disallowed as an entry, regardless of the other dimensions.
- **segments** — a list of `[start, end]` date ranges ("EOD segment model"). If non-empty, this overrides ALL other scheduling modes (fixed dates or DTE cycles) and switches to segment-chained scheduling (below).

**Fixed-entry-date mode** (used when `allow_dates` is non-empty and `segments` is empty): the backtest enters exactly one trade on each listed date (deduplicated, sorted, clipped to the run's `[from,to]` and to the data's coverage). For each such date, the weekly cycle is the nearest expiry on/after that date; the weekday/block-date filter still gates the date. This is a "one trade per listed date" mode, not a chain.

**Segment (date-range) mode.** For each `[seg_start, seg_end]` segment (clipped to the backtest range and to data coverage): the engine walks trading day by trading day within the segment, entering the **first allowed day** (subject to weekday/block-date filters), then **chains same-day re-entries** on every subsequent exit day, continuing until the segment's end is reached. On each iteration:
- The traded cycle `e_k` = the nearest listed expiry on/after the current candidate entry day; but if a chained re-entry's `e_k` would equal or precede the **previous** cycle traded (i.e. it would re-trade an expiring/expired contract), the engine instead rolls to the **next** expiry strictly after the previous cycle.
- If `rollover_reentry` is also enabled, the segment's chain additionally holds the **next expiry's** contract continuously (same semantics as §12's continuous-roll mode) rather than trading `e_k`'s own contract to its own expiry.
- A chained re-entry that lands on the exact same trading day as the prior segment's exit opens at the **prior exit's minute** (same-minute roll), not the leg's configured entry minute.
- If a cycle cannot be priced (a data gap), the engine simply advances one trading day and keeps scanning for the next available entry within the segment (so partial data coverage doesn't halt the whole segment).
- **"Exit when filter ends" / FILTER END clamping.** If a chained trade's own natural (DTE-scheduled) exit day would fall **after** the segment's last trading day, the position is instead **squared off on the segment's last trading day**, at each leg's own scheduled exit minute; any exit that would otherwise land past that boundary — **whatever the original reason** (SL/target/spot-adjust/scheduled) — is clamped to the segment boundary and re-tagged `FilterEnd`; the exit reason is overwritten, and **no re-entry occurs after this clamp** (the segment simply ends). Any spot-adjust/re-entry sub-segment that itself *opened* after the boundary is dropped entirely (never emitted), and any row that would end up with exit ≤ entry after clamping is dropped as a safety net (never emit zero/negative-duration rows). If `rollover_reentry` is on, non-clamped scheduled exits within the chain are relabelled `Rollover` rather than `Time`.

**Same-day re-entry chaining (normal DTE mode too, outside segments).** Even without `filter.segments`, the plain DTE-scheduled loop tracks the previous trade's exit (day, bar); if the next scheduled cycle's entry day exactly equals the prior trade's exit day, the new trade's entry bar is forced to the prior exit's bar (rather than the configured entry minute) — modeling a continuous same-day roll.

## 15. Overall (Portfolio-Level) Stop Loss / Target and Square-Off Modes

**Overall stop/target (`OverallStop`)** applies a single combined MTM threshold across ALL legs simultaneously, requiring all legs to share an identical entry (day, bar) and exit (day, bar) schedule (if legs' schedules diverge, overall-mode pricing fails for that trade). Basis options:
- **Amount / Points** — absolute combined MTM in premium **points** (Σ per-leg points, no lot/quantity multiplication — i.e. rupee-agnostic points convention).
- **PremiumPct** — a percent of the total entry premium deployed: `threshold = value/100 * Σ(entry_premium_i)` across all legs (points).
- **UnderlyingPts** — absolute spot move in points: `threshold = value*100` (hundredths).
- **UnderlyingPct** — percent of the entry spot of the (first) leg: `threshold = entry_spot_leg0 * value/100`.

Each scanned bar (from entry_bar+1 through the shared exit_bar), the engine computes each leg's running MTM in points: `pnl_i = entry_price_i − running_close_i` (Sell) or `running_close_i − entry_price_i` (Buy); `combined = Σ pnl_i / 100` (points). The underlying-basis check instead uses `|spot_close − entry_spot_leg0|` compared to the underlying threshold (matched against **either direction**, i.e. it triggers on the absolute move regardless of rise/fall). Triggers:
```
Overall SL:     combined ≤ −threshold        (points-basis)   OR   |spot_move| ≥ threshold   (underlying-basis)
Overall Target: combined ≥  threshold        (points-basis)   OR   |spot_move| ≥ threshold   (underlying-basis)
```
On a hit, **every leg exits together** at that bar's close prices (with slippage), tagged `OverallSl` / `OverallTarget`; MAE/MFE per leg are still computed over each leg's own running high/low up to that bar.

**Square-off modes (`SquareOff`).** Applies specifically to per-leg SL/target triggers (not the overall-stop mechanism above):
- **Partial** (default) — each leg's SL/target fires and exits **independently**; other legs continue running toward their own scheduled exit / stops unaffected.
- **Complete** — the **first** leg (chronologically) whose SL, trailing-stop, or target fires forces **every other leg** (and any re-entries scheduled to open after that trigger moment) to close **at that same bar**, using that bar's option close (with slippage). Non-triggering legs are tagged with a collateral reason: `CompleteStopLoss` if the trigger was an SL/trail, or `CompleteTarget` if it was a target. Re-entries that would have opened strictly after the trigger point are dropped entirely (the whole trade is considered over). Legs already exiting at/before the trigger are left untouched.

## 16. Slippage

A single per-side slippage percent (`slippage_pct`, 0–100, clamped) applies to both entry and exit fills:
```
p = clamp(slippage_pct, 0, 100) / 100
Entry, Sell:  filled_price = raw_price * (1 − p)   (seller receives less)
Entry, Buy:   filled_price = raw_price * (1 + p)   (buyer pays more)
Exit,  Sell:  filled_price = raw_price * (1 + p)   (buyer-to-close pays more, i.e. costs the seller)
Exit,  Buy:   filled_price = raw_price * (1 − p)   (seller-to-close receives less)
```
Each result is rounded to the nearest hundredth-integer. In words: slippage always works **against** the trade — a Sell leg gets a worse (lower) entry fill and a worse (higher) exit fill; a Buy leg gets a worse (higher) entry fill and a worse (lower) exit fill.

## 17. Intraday Every-Day Mode (`run_intraday`)

Each trading day in the requested range is treated as an independent single-day trade: legs (options-only; Futures/Midcap100 legs are skipped in this mode) enter at their configured minute and exit at their configured minute on the **same calendar day**, trading the nearest expiry of the leg's type on/after that day (per §13's intraday nearest-expiry rules). Same-day SL/target re-entry uses a single re-entry count and fresh/fixed flag (no separate SL/target budget split): re-entry is always immediate (same minute as the exit), continues consuming the count until exhausted, and always stops at/before the day's configured exit bar (no zero-duration segments). If any leg fails to price (entry ≥ exit bar, or missing data) the whole day is skipped and counted in `skipped`.

## 18. Exit Reason Enumeration

- **Time** — scheduled DTE/minute exit reached with no stop/target/adjust intervening; fill = scheduled bar close.
- **StopLoss** — per-leg SL (plain, buffer, breakeven-tightened, or underlying-basis) triggered.
- **Target** — per-leg target (premium or underlying-basis) triggered.
- **TrailingStop** — per-leg trailing stop, once armed, triggered.
- **OverallSl / OverallTarget** — portfolio-level combined MTM (or underlying) threshold triggered; all legs exit together.
- **SpotAdjust** — whole-trade exit because the NIFTY (main) underlying breached the configured spot-adjustment threshold.
- **MidcapSpotAdjust** — whole-trade exit because the independent Midcap-index spot-adjustment threshold breached (and won the earliest-of-two race against a NIFTY breach, if both configured).
- **CompleteStopLoss / CompleteTarget** — under Square-Off = Complete, a leg was force-closed because another leg's SL / target fired first that bar.
- **FilterEnd** — the entry-filter/segment window ended before the trade's natural exit; the still-open leg was squared off on the segment's last trading day (whatever the original in-window trigger reason would have been is discarded; no re-entry follows).
- **Rollover** — under `rollover_reentry` (either the whole-strategy mode or a segment chain with rollover-reentry enabled), the position's scheduled ("Time") exit was reached at a roll boundary and the chain continues into the next contract; relabelled from Time to signal a continuation rather than a true close.

## 19. Analytics — Trade Grouping, P&L, and NAV (analytics.rs)

**Grouping legs into a trade / NAV node.** Per-leg rows are grouped by the key `(trade_id, segment)` — a "NAV node." A normal trade has a single segment (0), so node ≡ trade_id and grouping is unchanged from a naive per-trade view. A spot-adjustment trade with re-entry cascades splits into **one node per re-entry segment** (0, 1, 2, …), each becoming its own successive step in the compounding NAV chain; legs sharing a segment (i.e. entered simultaneously as one multi-leg position) are combined together within that single node. Nodes are ordered chronologically by `(first-leg entry_date, entry_minute, trade_id, segment)` so that spot-adjust cascades compound in true execution order even across different trade_ids.

**Per-leg contribution to a node.** `entry_spot` = the first leg's entry spot (hundredths → real points). For each leg in the node: `net_points += leg.net_pnl` (in hundredths); leg's own percent contribution = `leg.net_pnl / entry_spot * 100` (i.e. leg P&L expressed as a percent of the **entry spot level**, not of the leg's own premium — this is the fixed EOD convention). CE legs and PE legs are separately summed into `ce_pnl`/`ce_pnl_pct` and `pe_pnl`/`pe_pnl_pct`.

**Trade-level Net P&L and %P&L:**
```
Net P&L (points) = Σ leg.net_pnl  (over all legs in the node)   [rupee P&L = this * qty/lot elsewhere; analytics stays in points]
% P&L = Net P&L / entry_spot * 100
```
**Spot P&L** (the underlying's own move over the trade) = `(exit_spot − entry_spot)` of the node's first leg, in real points.

**Net-MAE cross-pairing per node** — exactly as described in §8: sum leg MAE%/MFE% by bull/bear classification, then `Final MAE = min(bull_mae+bear_mfe, bull_mfe+bear_mae)`.

**Cumulative NAV (compounding from 100).** Nodes are processed in chronological order maintaining a running `prev_cum` (starts at 100.0) and `prev_peak` (starts at 100.0):
```
cumulative_i = prev_cum * (1 + pnl_pct_i / 100)
peak_i       = max(prev_peak, cumulative_i)
dd_i         = cumulative_i − peak_i                     (points, can be 0 or negative)
%dd_i        = dd_i / peak_i * 100   (0 if peak is 0)
```
**Lowest NAV / Actual Live DD — the "previous-trade peak" rule.** This is the key convention: the lowest intra-trade NAV a trade could have touched (using its Final MAE, i.e. its worst intra-trade excursion, not its closing P&L) is computed off the **PRIOR** cumulative/peak (not the trade's own new cumulative/peak):
```
lowest_nav_i = prev_cum * (1 + final_mae_i / 100)
live_dd_i    = (lowest_nav_i / prev_peak − 1) * 100        (0 if prev_peak is 0)
```
i.e. Live DD measures how far below the **peak established by all trades up to and including the previous one** the current trade's worst intra-trade excursion would have pulled the NAV — NOT relative to this trade's own new peak (which could be higher if this trade closed positively despite a bad excursion mid-trade). The very first trade in the sequence uses `prev_cum = prev_peak = 100.0` (i.e. "first peak = 100" — the initial capital baseline before any trade has run). After each node, `prev_cum ← cumulative_i`, `prev_peak ← peak_i`.

**Patch (gap-split) NAV re-basing.** For reporting patches (contiguous runs of trades split wherever the gap between one trade's exit and the next's entry exceeds a configurable `gap_days` threshold), the NAV/peak/live-DD chain **restarts at 100 / 100** at the start of each new patch (the "first trade peak = 100" rule applies per-patch, not just globally) — otherwise the same cumulative/peak/lowest-NAV/live-DD formulas apply verbatim within each patch. Each patch also reports `ret_pct = last_trade_cumulative − 100` and `max_dd_pct = min(dd_pct)` across its trades.

## 20. Summary Statistics

Let n = number of trades (nodes).

- **Win % / Loss %** = (count of trades with `pnl_pct > 0` or `< 0`) / n * 100. Trades with exactly 0% P&L count toward neither.
- **Avg Win % / Avg Loss %** = mean of the `pnl_pct` values among winners / losers respectively (0 if none).
- **Max DD %** = the most negative `dd_pct` across all trades (i.e. `min` over the per-trade %DD series, which are all ≤ 0).
- **CAGR** (analytics.rs convention): using the FINAL cumulative NAV of the whole trade sequence and the span in **calendar days** from the first trade's entry date to the last trade's exit date, `years = max(span_days/365, 0.01)` (floors the exponent's denominator to avoid huge CAGR values on very short spans), then:
  ```
  CAGR = ((final_NAV/100)^(1/years) − 1) * 100
  ```
- **CAR/MDD** = `(CAGR/100) / |MaxDD%|` (0 if MaxDD is ~0).
- **Profit Factor and Reward:Risk use Net P&L in POINTS, not %P&L** (explicit EOD convention):
  ```
  gross_win  = Σ (net_pnl_points) over trades with net_pnl > 0
  gross_loss = |Σ (net_pnl_points) over trades with net_pnl < 0|
  Profit Factor = gross_win / gross_loss   (999.99 if gross_loss ≈ 0 and gross_win > 0; 0 if both ≈ 0)
  avg_win_pts  = gross_win / (#winning trades)
  avg_loss_pts = −gross_loss / (#losing trades)   (negative)
  Reward:Risk  = |avg_win_pts| / |avg_loss_pts|
  ```
- **Expectancy** (uses %P&L, distinct formula from Reward:Risk, EOD `base.py:1065` convention):
  ```
  exp_ratio  = avg_win_pct / |avg_loss_pct|
  Expectancy = exp_ratio * (win_pct/100) − (loss_pct/100)
  ```
- **Max Win % / Max Loss %** = the single best / worst `pnl_pct` among winners / losers.
- **Win/Loss streaks** = the longest consecutive run (in chronological trade order) of strictly-positive / strictly-negative `pnl_pct` trades (a zero-P&L trade resets neither streak counter but also doesn't extend either — it simply breaks both running counters implicitly by not incrementing them, since the streak counters are reset only on a sign flip in the code's logic, a flat trade neither increments nor is counted; effectively it does not extend a streak).
- **Live DD Max / Avg** = the min / mean of the per-trade `live_dd` values (as defined in §19).

**Outlier analysis (Top-N / Bottom-N stripped, for N = 1, 2, 3).** Trades are ranked by `pnl_pct` ascending. For each `N` in {1,2,3}:
```
positive_outlier[N] = sum of the top-N (highest %P&L) trades' pnl_pct
negative_outlier[N] = sum of the bottom-N (lowest %P&L) trades' pnl_pct
```
If `n > 2N` (enough trades remain after exclusion), the NAV/peak/Live-DD chain is **rebuilt from scratch at 100/100**, walking the trades in original chronological order but **skipping** the excluded top-N and bottom-N trades entirely (as if they never happened), recomputing `cumulative`, `peak`, `lowest_nav` (using each surviving trade's own `final_mae`, against the *previous surviving trade's* cum/peak — same previous-peak rule as §19), and `live_dd` at each step; `outlier_live_dd[N] = min` of the resulting Live-DD series over the reduced trade set (the "worst live DD with the N best and N worst trades stripped out"). If there aren't enough trades (`n ≤ 2N`), the outlier-stripped Live-DD for that N is left at 0.

## 21. Reporting Layer Cross-Check (algotest.rs) — Additional/Derived Metrics

The Excel report layer (`algotest.rs`) consumes `analytics.rs`'s per-trade rows and re-derives (or duplicates, for cross-check parity) most of the same statistics, with a few **report-only derived columns** not present in the core `analytics.rs` structs:

- **CAGR (Options) vs CAGR (Spot).** The report computes TWO CAGRs distinctly: "CAGR (Options)" grows the strategy's own compounding NAV from the FIRST trade's cumulative value to the LAST trade's cumulative value (not from a fixed 100 baseline — i.e. `(final_cum/first_cum)^(365/days) − 1`), using a strict **365-day year exponent** (not the `max(days/365,0.01)` floor used in analytics.rs's CAGR — a slightly different convention at the report layer). "CAGR (Spot)" applies the identical formula to the underlying **index spot** itself, growing from the first trade's entry spot to the last trade's exit spot: `(last_exit_spot/first_entry_spot)^(365/days) − 1`. Both use calendar days from the first trade's entry date to the last trade's exit date.
- **CAR/MDD (Booked)** = `(CAGR_Options/100) / |MaxDD%|`, where MaxDD% here is derived independently at the report layer by walking the combined (or NIFTY-only) cumulative NAV series and taking the worst peak-to-trough percentage drop (a classic running-peak drawdown, not the per-trade "previous peak" convention) — labeled "Booked" to distinguish it from the live (intra-trade) variant below.
- **CAR/MDD Live** = `(CAGR_Options/100) / |Live DD Min|`, using the worst (most negative) Actual Live DD value across all trades (the `min` of the per-trade `live_dd` series, same definition as analytics.rs) instead of the booked/closing max drawdown — this captures the CAGR-to-worst-intra-trade-excursion ratio rather than CAGR-to-worst-closing-drawdown.
- **ROI vs Spot** = `Σ(trade %P&L) / |Σ(spot %P&L)|` — the strategy's total percent return divided by the absolute value of the underlying index's own total percent return over the same trades, expressing the strategy's return as a multiple of a buy-and-hold-the-spot benchmark. With Midcap overlay active, this is rendered as a raw ratio (e.g. "2.35x"); without overlay it's rendered as a percentage.
- **Expectancy Ratio** (report-layer, distinct formula from analytics.rs's `expectancy`): `((win_rate/100)*avg_win − (loss_rate/100)*|avg_loss|) / |avg_loss|`, where `avg_win`/`avg_loss` here are computed over %P&L directly (sum of positive %P&L / count of winners, and sum of negative %P&L / count of losers) — algebraically this equals `(win_rate/100)*(avg_win/|avg_loss|) − (loss_rate/100)`, the same structural shape as the core `expectancy` formula but independently recomputed at the report layer from raw trade lists rather than reusing `Summary.expectancy`.
- **Outlier Live DD (Without Outlier k) + Avg** — the report layer recomputes the same top-k/bottom-k-stripped NAV rebuild as analytics.rs (§20), but additionally reports both the **minimum** ("worst") and the **average** Live DD across the stripped series for each `k` (analytics.rs's `Summary.outlier_live_dd` array only carries the worst value per k; the report's `ldd_exc` helper returns both worst and average, rounding each intermediate lowest-NAV/live-DD value to 2 decimal places before aggregating, to match a spreadsheet-rounding convention).
- **Monthly return tables** aggregate Net P&L (points) and %Net P&L by calendar month, each with its own Max DD, DD-days, and Reward/MaxDD (R/MDD) columns computed the same way as the top-level summary but scoped to each month's trade subset.
- **Patch-wise sheet** re-bases NAV to 100 at the start of each date-gap-split patch (same `patches()` logic as analytics.rs §19), reporting per-patch CAGR, terminal Net P&L %, and worst Live DD within the patch.

All of the Net P&L / Cumulative / Peak / DD / %DD / Lowest NAV / Actual Live DD columns rendered per-trade in the Excel sheet are **direct pass-throughs** of the `TradeAnalytics` fields computed in analytics.rs (§19) — the report layer performs no re-derivation of those particular columns, only of the summary-sheet aggregate statistics enumerated above.

## 22. Midcap Overlay (overlay.rs)

The overlay module combines a NIFTY options strategy's own trade results with a hypothetical parallel position taken on the **Midcap-100 index** itself (not options — a synthetic spot/future position), producing a "Combined" P&L stream and NAV chain used when a Midcap overlay is configured.

**Per-NIFTY-trade Midcap leg.** For each NIFTY trade node (keyed by `(trade_id, segment)`, matching the same segment-aware keying as analytics.rs so spot-adjust re-entry segments get their own independent Midcap entry/exit bars), the Midcap entry price = the Midcap index's own close at the NIFTY trade's entry (day, bar); the Midcap exit price = the Midcap index's close at the NIFTY trade's exit (day, bar) — UNLESS the Midcap overlay has its own **independent spot-adjustment** configured (`MidcapConfig.spot_adjust`), in which case the Midcap leg's exit is **truncated early** to the first bar the Midcap index itself breaches that threshold (computed with the identical rise/fall/both + Pct/Points formula as §10, but scanned on the Midcap series) — the NIFTY side of the trade is entirely unaffected by this truncation; only the overlay's hypothetical Midcap P&L uses the earlier exit point.

**Midcap leg P&L formula, per configured `MidcapLeg{mode, position, cost_pct_per_month}`:**
```
raw = midcap_exit_spot − midcap_entry_spot
sp  = −raw   (position = Sell)   ;   raw   (position = Buy)
sp_pct = sp / midcap_entry_spot
csign = +1 (Sell) ; −1 (Buy)
roll = cost_pct_per_month/100 * calendar_days_held / 30      [calendar days from NIFTY entry to the (possibly truncated) Midcap exit]

Mode = Spot:          leg_pnl_pct = sp_pct                (no rollover cost)
Mode = Hypothetical:  leg_pnl_pct = sp_pct + csign * roll  (adds a monthly carrying cost, sign flipped by position)
```
The reported "rollover %" column = `csign * roll * 100` (0 for Spot mode). Multiple configured Midcap legs are summed together (`leg_pnl_pct_frac` accumulates across all `cfg.legs`).

**Carry-adjusted Midcap MAE/MFE.** Over the (entry_bar, effective-exit_bar] window (entry bar excluded, same convention as §8), for each calendar day `d` in the window the engine computes that day's own **carry** `cr = cost_pct_per_month/100 * (days from d to the final Midcap exit day)/30` — i.e. the carry embedded in the hypothetical price **decreases** as the exit approaches (present-valued forward to the effective exit date, recomputed per day). The carry is applied identically regardless of position (the carry itself is never sign-flipped — only which price extreme counts as "adverse" flips with position):
```
f_entry = midcap_entry_spot * (1 + roll)          [roll = the entry-day's own full-window rollover fraction from above]
for each bar in window: h = bar.high/100 * (1+cr_day) ; l = bar.low/100 * (1+cr_day)
max_fh = running max(h) ; min_fl = running min(l)     (defaults to f_entry if window is empty)

Buy leg:  MAE% = (min_fl/f_entry − 1)*100 ; MFE% = (max_fh/f_entry − 1)*100
Sell leg: MAE% = (1 − max_fh/f_entry)*100 ; MFE% = (1 − min_fl/f_entry)*100
```

**Combined per-trade values.**
```
combined_net_pct = nifty_trade_pnl_pct + Σ(midcap_leg_pnl_pct)
```
**Combined Net-MAE cross-pairing** (note: this combines the trade's aggregate NIFTY-leg MAE/MFE, already summed across all NIFTY legs of the node, with the Midcap overlay's own total MAE/MFE — NOT the bull/bear cross-pairing of §8, since the Midcap side is a single synthetic position, not classified bull/bear):
```
nm1 = midcap_total_mfe + nifty_total_mae
nm2 = midcap_total_mae + nifty_total_mfe
combined_final_mae = min(nm1, nm2, combined_net_pct)
```
Note the extra clamp against `combined_net_pct` itself — the combined worst excursion can never be reported as better (higher) than the trade's own final realized combined return.

**Combined NAV chain** — identical compounding/peak/lowest-NAV/live-DD formulas as §19, applied to `combined_net_pct` / `combined_final_mae` in place of the NIFTY-only `pnl_pct`/`final_mae`, maintaining its own running `nav`/`peak` state across trades in the same chronological node order, with the same "first trade's prev_peak = 100" rule:
```
combined_cumulative_i = prev_nav * (1 + combined_net_pct_i/100)
combined_peak_i       = max(prev_peak, combined_cumulative_i)
combined_dd_pct_i     = (combined_cumulative_i/combined_peak_i − 1)*100
combined_lowest_nav_i = prev_nav * (1 + combined_final_mae_i/100)
combined_live_dd_i    = (combined_lowest_nav_i/prev_peak − 1)*100
```
**Degenerate case.** If the Midcap index has no data at the NIFTY trade's entry/exit bars (or the entry spot is exactly 0), the overlay degenerates to the NIFTY-only result for that trade (all Midcap fields zeroed; `combined_net_pct = nifty_pnl_pct`), so the combined NAV chain never breaks on a data hole.

**Spot vs Hypothetical mode summary label.** The overlay is reported using the label "Hypothetical Future" if **any** configured Midcap leg uses `MidcapMode::Hypothetical`; otherwise "Spot". This purely affects report labeling, not the per-leg computation (each leg's own mode is applied independently as above; a mixed-mode overlay with both Spot and Hypothetical legs is summed leg-by-leg per the formulas above).

