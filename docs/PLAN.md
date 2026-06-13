# intraday-algo — architecture & build plan

Independent, **pure-Rust** intraday (1-minute) backtester + optimizer with **exact EOD
calculation/output parity**, separate from the EOD app (own ports + datastore, no
Python/Postgres/Redis), tuned to a 16 GB / i5-14500 box and engineered to **never OOM-kill**.

## Initial scope
- **Test iteration:** ONE YEAR, **2025-01-01 → 2026**, complete NIFTY + Midcap data.
- **Later:** full history **from 2019** (will require the `GlobalDataFeed Date Wise Data`
  source — per-contract CSVs only start 2023-09-28).
- v1 instruments: NIFTY + Midcap (options + **real** index spot). Futures = v2.

## Data source (verified read-only)
Zerodha SMB share `…/AAKASH/zerodha-data-processed/`:
- Options: `NFO_PREPARED/INDICES-OPTION/{NIFTY,MIDCPNIFTY,…}/` per-contract CSVs
  `NIFTY{DDMMMYY}{STRIKE}{CE|PE}.csv`, header
  `Ticker,Date,Time,Expiry Date,Open,High,Low,Close,Volume,Open Interest,Padding Flag`.
- Real index spot: `NIFTY 50.csv`, `NIFTYMIDSELECT.csv`.
- Rules: filter `Padding Flag==1`; **UNION** primary (`AAKASH/…`) + fallback
  (`Manan Pujara/…`) — fallback supplies the `06FEB25` expiry missing from primary; skip
  `GlobalDataFeed *` subdirs. Session 09:15–15:30 (~375 1-min bars/day).

## Workspace
`idata` (ingest + columnar store + calendars + mmap loader) · `iengine` (pure backtest) ·
`ioptim` (rayon sweep) · `ireport` (xlsx/zip) · `iserver` (axum API + queue + memory-gate +
SQLite) · `icli` (migrate/backtest/optimize) · `frontend` (React+Vite, later).

### On-disk store
```
$INTRADAY_DATA_DIR/{SYMBOL}/
  options/year=YYYY/month=MM/YYYY-MM-DD.parquet   # cold full chain, ZSTD, x100 ints
  spot/{SYMBOL}-spot-YYYY.parquet                 # real index 1-min OHLC
  snapshots/YYYY-MM-DD.its2                        # hot mmap full-chain day snapshot
  expiries.json                                    # stable expiry_idx map
  _manifest.sqlite                                 # idempotent ingest (sha256/day)
```
Prices/strikes as `i64 = value*100`. **Expiry & trading-day calendars are derived from the
data** (distinct `Expiry Date` / `Date`); weekly/monthly = last weekly of a month is monthly;
DTE = `trading_day_before` binary search. Auto-handles holiday-shifted expiries.

## EOD parity rules
- **Timing:** DTE picks the days (EOD `trading_day_before`, cases 0/0,1/1,1/0,…), time-of-day
  picks the minute (entry 09:27 / exit 15:15). Multi-day or same-day holds; intraday stop
  scan spans overnight gaps.
- **Fills:** 1-minute candle **Close** at the scheduled time (AlgoTest convention).
- **Stops:** SL/Target/Trail detected via each minute's **High–Low**; underlying/overall/
  momentum/ASAP on minute **close**.
- Strike modes (ATM/ITM/OTM, pct_of_atm, closest_premium, premium gte/lte/range,
  straddle_width, atm_straddle_prem_pct) + zero-contracts shift; fixed vs fresh on re-entry.
- SL-with-buffer (gap via bar open vs level, buffer capped at bar H/L; clamp + early
  re-anchor). MAE/MFE (entry-bar excluded, /entry_spot, SL adverse-cap; Net MAE cross-pair).
- Analytics: cumulative from 100 (compounding), peak/DD/%DD, Lowest NAV =
  prev_cum*(1+final_mae%), **Actual Live DD = lowest_nav/prev_peak − 1** (first peak=100),
  CAGR/CAR-MDD/win%/expectancy/outliers. NIFTY+Midcap overlay. Excel + patch-wise 4th tab.
- **Parity harness:** feed the engine daily-equivalent bars → must reproduce the EOD tradesheet.

## OOM-safety (hard requirement — structurally impossible to be killed)
1. **Read-only file-backed mmap** for all market data (clean pages, kernel-evictable; no swap).
2. **Strict streaming** — migration day-at-a-time via bounded channel; engine day-by-day;
   reporting/optimizer spill to disk; never materialize the full range.
3. **App memory-gate (MB semaphore)** — jobs queue instead of over-allocating.
4. **cgroup `MemoryHigh < MemoryMax`** — kernel reclaims before it kills.
5. **mimalloc + RSS watchdog** — return memory to OS; pause admitting jobs near the ceiling.

## Hardware profiles (i5-14500, 20 threads, 14 GiB usable, 24 GB swap)
- `coexist` (default, EOD running): gate ~3 GB, cgroup High=3G/Max=3.5G, optimizer 4–6 threads.
- `intraday-alone`: gate ~8 GB, cgroup High=9G/Max=10G, all 20 threads.
- Targets: single backtest ≤~1–2 s warm; 1k-combo sweep scales ~linearly; migration at flat RSS.

## Ports
API `8200` (EOD 8000) · frontend dev `4200` (EOD 3000) · SQLite only (no pg/redis).

## Phases
0 scaffold · 1 data layer (migrate + store + calendars + loader) · 2 engine single-leg ·
3 full strategy features · 4 analytics + Midcap overlay · 5 reporting · 6 optimizer ·
7 server/API · 8 frontend · 9 hardening + perf/OOM gates. Each phase has parity + memory exit gates.
