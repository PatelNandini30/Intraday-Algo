# intraday-algo

Independent, **pure-Rust** intraday (1-minute) options backtester + optimizer for NIFTY and
Midcap. Reproduces the EOD app's calculations/outputs exactly, on 1-minute bars. Runs on its
own ports + datastore so it can coexist with the EOD app on a 16 GB machine without OOM.

> Design & rationale: see `docs/PLAN.md` (mirror of the approved architecture plan).

## Workspace layout

| Crate | Responsibility |
|-------|----------------|
| `idata`   | SMB-CSV → columnar store (Parquet + `ITDS2` mmap day-snapshots), expiry/trading-day calendars, memory-bounded mmap loader. |
| `iengine` | Core single-strategy backtest (EOD-parity formulas). Pure, deterministic, no I/O. |
| `ioptim`  | Parameter-sweep optimizer (rayon) over `iengine`. |
| `ireport` | Excel/ZIP output via `rust_xlsxwriter`. |
| `iserver` | `axum` HTTP API + in-process job queue + MB memory-gate + SQLite job store. |
| `icli`    | Headless `migrate` / `backtest` / `optimize` commands. |
| `frontend`| React + Vite SPA over the Rust API (added later). |

## Build

```bash
cargo build            # debug
cargo build --release  # tuned release
cargo test             # golden + parity tests
```

## Data source (read-only)

Migrated from the Zerodha SMB share into a local store under `$INTRADAY_DATA_DIR`
(default `/data/intraday`). Options unioned from PRIMARY + FALLBACK, `Padding Flag=1`
rows filtered. See `crates/idata`.

## Ports (must not collide with the EOD app)

- API: `8200` (EOD uses 8000) · Frontend dev: `4200` (EOD uses 3000)
- No Postgres/Redis — embedded SQLite only.
