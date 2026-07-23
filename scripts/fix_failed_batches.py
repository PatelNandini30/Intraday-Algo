#!/usr/bin/env python3
"""Re-read the 3 batches that failed in the full build (int32 overflow now
saturated in build_parquet_from_manan.OPT_SELECT) and merge their contracts
into the existing Downloads parquet, then re-split per day and swap.

Reads only ~1,500 CSVs over SMB; everything else is local.
"""
import importlib.util, os, glob, shutil, time

spec = importlib.util.spec_from_file_location("b", "/home/aff34/Downloads/intraday-algo/scripts/build_parquet_from_manan.py")
b = importlib.util.module_from_spec(spec); spec.loader.exec_module(b)
con = b.con
def log(m): print(f"[{time.strftime('%F %T')}] {m}", flush=True)

FINAL_OPT = f"{b.FINAL}/options"          # current 603-day tree (missing batches)
WORK = "/home/aff34/Downloads/.parquet_fix"
SUPP = f"{WORK}/supplement.parquet"
NEWOPT = f"{WORK}/out/options"
shutil.rmtree(WORK, ignore_errors=True); os.makedirs(WORK)
con.execute(f"SET temp_directory='{WORK}/dt'")

names = [l.strip() for l in open(b.CONTRACTS) if l.strip()]
files = [f"{b.SRC}/{n}.csv" for n in names]
BATCH = b.BATCH                              # 500
failed = [25, 35, 51]
supp_files = [f for i in failed for f in files[i*BATCH:(i+1)*BATCH]]
log(f"re-reading {len(supp_files)} files from failed batches {failed} (saturating cast) over SMB...")

lst = ",".join("'" + f.replace("'", "''") + "'" for f in supp_files)
sel = b.OPT_SELECT.replace("{files}", lst)
sel = f"SELECT * FROM ({sel}) WHERE ts_min BETWEEN 555 AND 929"
con.execute(f"COPY ({sel}) TO '{SUPP}' (FORMAT PARQUET, COMPRESSION ZSTD)")
ns = con.execute(f"SELECT count(*) FROM read_parquet('{SUPP}')").fetchone()[0]
log(f"supplement rows: {ns:,}")

# combined = existing base (already deduped) UNION ALL supplement (disjoint contracts)
cols = "symbol,trade_date,ts_min,expiry_date,strike_x100,opt_type,open_x100,high_x100,low_x100,close_x100,volume,oi,month,year"
log("repartitioning combined (base + supplement) into month tree...")
STAGE = f"{WORK}/stage"
con.execute(f"""
  COPY (
    SELECT {cols} FROM read_parquet('{FINAL_OPT}/**/*.parquet')
    UNION ALL
    SELECT {cols} FROM read_parquet('{SUPP}')
  ) TO '{STAGE}' (FORMAT PARQUET, COMPRESSION ZSTD, PARTITION_BY (year, month),
                  WRITE_PARTITION_COLUMNS true, OVERWRITE_OR_IGNORE true)
""")

os.makedirs(NEWOPT, exist_ok=True)
months = sorted(glob.glob(f"{STAGE}/year=*/month=*"))
log(f"splitting {len(months)} months into per-day files...")
total = 0
for md in months:
    y = md.split("year=")[1].split("/")[0]; m = md.split("month=")[1]
    outdir = f"{NEWOPT}/year={y}/month={m}"; os.makedirs(outdir, exist_ok=True)
    days = [r[0] for r in con.execute(f"SELECT DISTINCT trade_date FROM read_parquet('{md}/*.parquet') ORDER BY 1").fetchall()]
    for d in days:
        ds = d.isoformat()
        # dedup defensively within day on the natural key
        con.execute(f"""
          COPY (SELECT {cols} FROM read_parquet('{md}/*.parquet')
                WHERE trade_date = DATE '{ds}'
                QUALIFY row_number() OVER (PARTITION BY trade_date,ts_min,expiry_date,strike_x100,opt_type ORDER BY trade_date)=1
                ORDER BY expiry_date, strike_x100, opt_type, ts_min)
          TO '{outdir}/{ds}.parquet' (FORMAT PARQUET, COMPRESSION ZSTD)
        """)
    total += len(days)
log(f"wrote {total} per-day files.")

# swap options in place (keep existing spot)
first,last,rows = con.execute(f"SELECT min(trade_date),max(trade_date),count(*) FROM read_parquet('{NEWOPT}/**/*.parquet')").fetchone()
bak = f"{FINAL_OPT}.bak_prefix_missing"
shutil.rmtree(bak, ignore_errors=True)
os.rename(FINAL_OPT, bak)
shutil.move(NEWOPT, FINAL_OPT)
shutil.rmtree(bak, ignore_errors=True)
log(f"SWAP done: options {first}..{last} ({total} days, {rows:,} rows)")
shutil.rmtree(WORK, ignore_errors=True)
log("FIX DONE")
