#!/usr/bin/env bash
# Wait for the running NIFTY migrate to finish, then mirror the full local
# parquet store (options + spot, 2024 -> latest) into ~/Downloads/Parquet Data.
# Local-to-local copy. Does NOT touch the SMB share.
set -euo pipefail

SRC="/data/intraday/NIFTY"
DEST="/home/aff34/Downloads/Parquet Data/NIFTY"
MIGRATE_PID="${1:-}"

log(){ echo "[$(date '+%F %T')] $*"; }

# 1) Wait for migrate to exit (if a PID was given / can be found)
PID="$MIGRATE_PID"
[ -z "$PID" ] && PID="$(pgrep -f 'intraday migrate' | head -1 || true)"
if [ -n "$PID" ]; then
  log "waiting for migrate PID $PID to finish..."
  while kill -0 "$PID" 2>/dev/null; do sleep 30; done
  log "migrate process $PID has exited."
else
  log "no migrate process found; proceeding to copy current store."
fi

# small settle for final fsync
sleep 5

# 2) Mirror options + spot parquet
mkdir -p "$DEST/options" "$DEST/spot"
log "mirroring options parquet..."
rsync -a --delete "$SRC/options/" "$DEST/options/"
log "mirroring spot parquet..."
rsync -a --delete "$SRC/spot/" "$DEST/spot/"

# 3) Stamp a README with the actual range copied
FIRST=$(find "$DEST/options" -name '*.parquet' | sed -E 's#.*/##;s#\.parquet$##' | sort | head -1)
LAST=$(find "$DEST/options" -name '*.parquet' | sed -E 's#.*/##;s#\.parquet$##' | sort | tail -1)
NDAYS=$(find "$DEST/options" -name '*.parquet' | wc -l)
cat > "/home/aff34/Downloads/Parquet Data/README.md" <<EOF
# NIFTY parquet (full local mirror)

Mirror of /data/intraday/NIFTY built from the Manan/breezeapi source.
Range: ${FIRST} .. ${LAST}  (${NDAYS} trading days)

## Layout
NIFTY/options/year=YYYY/month=MM/YYYY-MM-DD.parquet
NIFTY/spot/NIFTY-spot-YYYY.parquet

Schema unchanged from the main store (value*100 fixed-point ints).
Source for this build: Manan Pujara / Breezeapi data (options primary + spot).
EOF

log "DONE. options range ${FIRST}..${LAST} (${NDAYS} days) -> $DEST"
du -sh "$DEST" 2>/dev/null || true
