#!/usr/bin/env bash
# Launch the intraday-algo stack: Rust API (port 8200) + React UI (port 4200).
# Independent of the EOD app (different ports, own data dir, no Postgres/Redis).
#
# Env overrides:
#   INTRADAY_DATA_DIR  (default /data/intraday)   local store with migrated snapshots
#   INTRADAY_GATE_MB   (default 3000)             memory-gate budget (coexist profile)
#   INTRADAY_PORT      (default 8200)             API port
#   UI_PORT            (default 4200)             frontend dev port
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DATA_DIR="${INTRADAY_DATA_DIR:-/data/intraday}"
GATE_MB="${INTRADAY_GATE_MB:-3000}"
API_PORT="${INTRADAY_PORT:-8200}"
UI_PORT="${UI_PORT:-4200}"

# Free a TCP port: kill whatever process is currently listening on it.
free_port() {
  local port="$1" pids
  # Try lsof first, fall back to fuser; both are no-ops if nothing is listening.
  if command -v lsof >/dev/null 2>&1; then
    pids="$(lsof -ti tcp:"$port" 2>/dev/null || true)"
  elif command -v fuser >/dev/null 2>&1; then
    pids="$(fuser "$port"/tcp 2>/dev/null || true)"
  fi
  if [ -n "${pids:-}" ]; then
    echo "==> port $port busy (pids: $pids) — killing"
    kill $pids 2>/dev/null || true
    sleep 1
    kill -9 $pids 2>/dev/null || true   # force-kill any survivors
  fi
}

echo "==> freeing ports $API_PORT and $UI_PORT if busy…"
free_port "$API_PORT"
free_port "$UI_PORT"

echo "==> building release (this is slow the first time)…"
cargo build --release --manifest-path "$ROOT/Cargo.toml"

echo "==> data dir: $DATA_DIR   gate: ${GATE_MB} MB   API: $API_PORT   UI: $UI_PORT"
if [ ! -d "$DATA_DIR" ]; then
  echo "!! data dir $DATA_DIR not found — migrate first, e.g.:"
  echo "   $ROOT/target/release/intraday migrate --symbol NIFTY --from 2025-01-01 --to 2026-02-06 --data-dir $DATA_DIR"
fi

# Start the API.
INTRADAY_DATA_DIR="$DATA_DIR" INTRADAY_GATE_MB="$GATE_MB" INTRADAY_PORT="$API_PORT" \
  RUST_LOG="${RUST_LOG:-info}" "$ROOT/target/release/iserver" &
API_PID=$!

# Start the UI (Vite dev server proxies /backtest,/optimize,/jobs to the API).
( cd "$ROOT/frontend" && [ -d node_modules ] || npm install ) >/dev/null 2>&1 || true
( cd "$ROOT/frontend" && npm run dev -- --host 0.0.0.0 --port "$UI_PORT" --strictPort ) &
UI_PID=$!

cleanup() { echo; echo "==> stopping…"; kill "$API_PID" "$UI_PID" 2>/dev/null || true; }
trap cleanup INT TERM EXIT

echo ""
echo "==> intraday-algo up:"
echo "      API  http://localhost:$API_PORT/health"
echo "      UI   http://localhost:$UI_PORT"
echo "    (Ctrl-C to stop)"
wait
