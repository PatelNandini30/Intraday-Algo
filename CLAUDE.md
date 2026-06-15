# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

Independent, **pure-Rust** intraday (1-minute) options backtester + optimizer for NIFTY and
Midcap. The hard requirement is **exact parity** with a separate EOD app's calculations and
tradesheet output, reproduced on 1-minute bars. It runs on its own ports + datastore so it
can coexist with the EOD app on a 16 GB box **without ever being OOM-killed**. No
Python/Postgres/Redis — embedded SQLite only.

`docs/PLAN.md` is the approved architecture/parity/OOM spec and the source of truth for
intended behavior. Read it before changing engine math, the data store, or memory handling.

## Build / test / run

```bash
cargo build --release            # tuned release (LTO, panic=abort); slow first time
cargo build                      # debug
cargo test                       # all tests (golden + EOD-parity)
cargo test -p iengine            # one crate
cargo test -p iengine name_of_test    # a single test by name substring
cargo clippy --all-targets       # toolchain pins clippy + rustfmt (rust 1.96.0)
cargo fmt
```

Toolchain is pinned in `rust-toolchain.toml` (1.96.0) — do not assume a newer compiler.

Run the full stack (Rust API on :8200 + React UI dev server on :4200):

```bash
./start.sh                       # builds release, starts iserver + vite, proxies API
scripts/bench.sh [data_dir]      # Phase-9 perf/OOM smoke: full-year backtest + sweep, peak RSS
```

CLI (`intraday` binary, from crate `icli`):

```bash
# Ingest SMB CSVs -> local store (Parquet cold chain + ITDS2 mmap snapshots)
target/release/intraday migrate --symbol NIFTY --from 2025-01-01 --to 2026-02-06 --data-dir /data/intraday
target/release/intraday migrate-index --symbol MIDCPNIFTY --spot-file <csv>   # spot-only series
# Single backtest from a strategy JSON (see examples/)
target/release/intraday backtest --strategy examples/nifty_atm_short_straddle.json --xlsx out.xlsx
target/release/intraday backtest --strategy ... --midcap-overlay --midcap-mode spot
# Parameter sweep from a spec JSON, optional ZIP of per-combo workbooks
target/release/intraday optimize --spec examples/optim_straddle.json --out sweep.zip
```

Defaults live as consts at the top of `crates/icli/src/main.rs`: date window
`2025-01-01..2026-12-31`, data dir `/data/intraday`, and `SMB_BASE` (the GVFS Zerodha
share). **Migration only works on the host** where the SMB share is mounted; the Docker
container mounts `/data/intraday` read-only and never migrates.

## Architecture

Six-crate workspace, layered so the engine is pure (no I/O) and trivially parallelizable:

- **`idata`** — ingest + storage + calendars + loader. Migrates Zerodha SMB per-contract CSVs
  (`Ticker,Date,Time,Expiry Date,O,H,L,C,Volume,OI,Padding Flag`), filtering `Padding Flag==1`
  and **UNION-ing a primary + fallback source dir** (the fallback supplies expiries missing
  from primary, e.g. `06FEB25`). Writes two representations per day (see store below).
  Ingest is idempotent via `_manifest.sqlite` (sha256 per symbol/day). Crucially, the
  **expiry and trading-day calendars are derived entirely from the data** (distinct
  `Expiry Date` / `Date` values) — there is no external holiday feed. Weekly/monthly
  classification: the last weekly within a calendar month is the monthly; DTE uses a
  `trading_day_before` binary search that auto-handles holiday-shifted expiries.
- **`iengine`** — pure, deterministic single-strategy backtest mirroring the EOD formulas.
  Key entry points in `engine.rs`: `run_backtest`, `run_backtest_aux`, `run_intraday`.
  `strategy.rs` is the strategy spec surface (`Strategy`, `Leg`, `StrikeMode`, `TimingSpec`,
  `StopSpec`/`TrailSpec`, `OverallStop`, `ReEntry`, `SpotAdjust`, `EntryFilter`). `analytics.rs`
  computes the EOD-identical analytics; `overlay.rs` the NIFTY+Midcap combined overlay.
- **`ioptim`** — rayon parameter sweep over `iengine` (`run`, `run_to_zip`). Spills per-combo
  output to disk rather than materializing all results.
- **`ireport`** — Excel/ZIP output via `rust_xlsxwriter` (`write_workbook`,
  `write_workbook_overlay`).
- **`iserver`** — `axum` HTTP API + in-process job queue + memory gate + SQLite job store;
  also serves the built SPA. Routes: `/health`, `/health/mem`, `/backtest`, `/backtest/xlsx`,
  `/optimize` (async job), `/jobs/:id`, `/api/intraday/backtest`. Env: `INTRADAY_PORT` (8200),
  `INTRADAY_DATA_DIR` (/data/intraday), `INTRADAY_GATE_MB` (3000), `INTRADAY_UI_DIR`.
- **`icli`** — headless `migrate` / `migrate-index` / `backtest` / `optimize` (binary
  `intraday`).

`frontend/` is a React 18 + Vite SPA (recharts) over the API; the vite dev server proxies API
routes to `localhost:8200`. The Dockerfile builds the UI and bundles it into the `iserver`
image so one binary serves UI + API on :8200.

### On-disk store (`$INTRADAY_DATA_DIR/{SYMBOL}/`)

```
options/year=YYYY/month=MM/YYYY-MM-DD.parquet   # cold full chain, ZSTD, x100 ints
spot/{SYMBOL}-spot-YYYY.parquet                 # real index 1-min OHLC
snapshots/YYYY-MM-DD.its2                        # hot mmap full-chain day snapshot (engine-facing)
_manifest.sqlite                                 # idempotent ingest ledger
```

The `.its2` (ITDS2) snapshots are the engine's read path — a fixed-layout little-endian binary
(header + spot + expiry table + strike table + contract table + per-minute data) for O(1)
random access with zero deserialization, loaded as read-only mmap. Format is documented in
`crates/idata/src/snapshot.rs`. The Parquet store is the cold/queryable copy.

### Conventions that matter

- **Fixed-point everywhere**: prices and strikes are `i64 = value * 100` (`Px` in
  `idata::types`). Never hash or compare floats; convert at the edges only. `opt_type`:
  `false`=CE, `true`=PE. Session is 09:15–15:30 IST = 375 one-minute bars; `ts_min` is
  minute-of-day (555..930).
- **EOD parity is the spec.** DTE picks the trading *days*, time-of-day picks the *minute*
  (e.g. entry 09:27 / exit 15:15). Fills use the 1-minute candle **Close** (AlgoTest
  convention); SL/Target/Trail are detected via each minute's **High–Low**. Analytics follow
  EOD rules exactly (cumulative-from-100 compounding, Live-DD prev-peak rule, etc. — see
  `docs/PLAN.md`). When changing engine math, the parity tests are the gate.
- **OOM-safety is structural, not best-effort** (PLAN's 5 layers): all market data is
  read-only file-backed mmap (clean, kernel-evictable, no swap); ingest/serve/report stream
  day-at-a-time and never materialize the full range; `iserver` admits jobs through an
  MB-budget semaphore (`INTRADAY_GATE_MB`); docker sets cgroup `MemoryHigh < MemoryMax`;
  mimalloc + an RSS watchdog return memory and pause admission near the ceiling. Preserve
  these invariants — do not introduce code that loads a whole symbol/range into RAM.
- The `DataStore` (`idata::loader`) serves snapshots through a byte-bounded LRU of mmaps
  shared via `Arc`, so optimizer threads share one mapping per day with no copy.

## Ports

API `8200` (EOD app uses 8000) · frontend dev `4200` (EOD uses 3000) · SQLite only.
