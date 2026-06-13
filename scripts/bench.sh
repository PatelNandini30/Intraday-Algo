#!/usr/bin/env bash
# Phase-9 perf/OOM smoke: time a full-year backtest + an optimizer sweep on the
# real store, and report peak RSS. Pass a data dir (default /data/intraday).
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DATA="${1:-/data/intraday}"
BIN="$ROOT/target/release/intraday"
FROM="${FROM:-2025-01-01}"; TO="${TO:-2026-02-06}"

echo "== single full-year backtest =="
/usr/bin/time -v "$BIN" backtest \
  --strategy "$ROOT/examples/nifty_atm_short_straddle.json" \
  --data-dir "$DATA" --from "$FROM" --to "$TO" 2>&1 \
  | grep -E "total P&L|Elapsed|Maximum resident"

echo "== optimizer sweep =="
/usr/bin/time -v "$BIN" optimize \
  --spec "$ROOT/examples/optim_straddle.json" --data-dir "$DATA" 2>&1 \
  | grep -E "ranked|Elapsed|Maximum resident"
