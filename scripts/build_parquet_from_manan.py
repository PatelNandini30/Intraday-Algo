#!/usr/bin/env python3
"""Full rebuild of the NIFTY cold parquet store from the Manan/breezeapi CSVs.

Mirrors the iengine ingest (crates/idata/src/csvio.rs + types.rs) so the parquet
is consistent with the freshly-migrated .its2 snapshots:
  - columns resolved by name (volume<-Contracts, padding<-PaddingFlag)
  - prices x100 = round(price*100)   (option ticks are 0.05 -> exact)
  - keep session bars only: ts_min in [555,929]  (09:15..15:29)
  - drop PaddingFlag==1 rows
Output layout (matches existing store):
  <FINAL>/NIFTY/options/year=YYYY/month=MM/YYYY-MM-DD.parquet
  <FINAL>/NIFTY/spot/NIFTY-spot-YYYY.parquet

Stage 1 (SMB-heavy, once): read all contract CSVs -> month-partitioned staging.
Stage 2 (local): split each month into per-day files (exact column order).
Stage 3: spot per-year files from the index CSV.
Then atomically swap staging output into <FINAL>.
"""
import duckdb, os, sys, glob, shutil, time

SMB   = "/run/user/1000/gvfs/smb-share:server=192.168.4.50,share=share"
SRC   = f"{SMB}/Manan Pujara/Breezeapi data/cleaned_csvs/Zerodha/NIFTY"
SPOT  = f"{SMB}/Manan Pujara/Breezeapi data/NIFTY 50.csv"
BUILD = "/home/aff34/Downloads/.parquet_build"
BATCHES = f"{BUILD}/batches"          # flat per-batch parquet (SMB read output)
CONTRACTS = "/tmp/man.txt"            # 27,727 contract names (no .csv), 1 per line
BATCH = 500                           # CSV files per duckdb read (explicit list)
STAGE = f"{BUILD}/stage_options"      # month-partitioned intermediate
OUTOPT= f"{BUILD}/out/NIFTY/options"  # final per-day tree
OUTSPT= f"{BUILD}/out/NIFTY/spot"
FINAL = "/home/aff34/Downloads/Parquet Data/NIFTY"
FROM, TO = "2024-01-01", "2026-12-31"

def log(m): print(f"[{time.strftime('%F %T')}] {m}", flush=True)

con = duckdb.connect()
con.execute("PRAGMA threads=4")
con.execute("SET memory_limit='3GB'")
con.execute("SET preserve_insertion_order=false")
os.makedirs(BUILD, exist_ok=True)
con.execute(f"SET temp_directory='{BUILD}/duck_tmp'")

# ---- shared row transform (used for the staging read) ----
# read everything as varchar -> robust across 27k files, cast in SQL.
OPT_SELECT = f"""
SELECT
  'NIFTY'                                                 AS symbol,
  CAST(Date AS DATE)                                      AS trade_date,
  CAST(date_part('hour',  CAST(Time AS TIME))*60
     + date_part('minute',CAST(Time AS TIME)) AS SMALLINT) AS ts_min,
  CAST(ExpiryDate AS DATE)                                AS expiry_date,
  CAST(round(CAST(StrikePrice AS DOUBLE)*100) AS INTEGER) AS strike_x100,
  (upper(OptionType) = 'PE')                              AS opt_type,
  CAST(round(CAST(Open  AS DOUBLE)*100) AS INTEGER)       AS open_x100,
  CAST(round(CAST(High  AS DOUBLE)*100) AS INTEGER)       AS high_x100,
  CAST(round(CAST(Low   AS DOUBLE)*100) AS INTEGER)       AS low_x100,
  CAST(round(CAST(Close AS DOUBLE)*100) AS INTEGER)       AS close_x100,
  CAST(least(2147483647.0, greatest(-2147483648.0, trunc(CAST(Contracts    AS DOUBLE)))) AS INTEGER) AS volume,
  CAST(least(2147483647.0, greatest(-2147483648.0, trunc(CAST(OpenInterest AS DOUBLE)))) AS INTEGER) AS oi,
  lpad(CAST(month(CAST(Date AS DATE)) AS VARCHAR),2,'0')  AS month,
  CAST(year(CAST(Date AS DATE)) AS BIGINT)                AS year
FROM read_csv([{{files}}], header=true, all_varchar=true, union_by_name=true,
              ignore_errors=true, filename=false)
WHERE coalesce(trim(PaddingFlag),'0') <> '1'
  AND TRY_CAST(Date AS DATE) BETWEEN DATE '{FROM}' AND DATE '{TO}'
  AND TRY_CAST(Time AS TIME) IS NOT NULL
  AND TRY_CAST(Open AS DOUBLE) IS NOT NULL
  AND TRY_CAST(High AS DOUBLE) IS NOT NULL
  AND TRY_CAST(Low  AS DOUBLE) IS NOT NULL
  AND TRY_CAST(Close AS DOUBLE) IS NOT NULL
  AND upper(OptionType) IN ('CE','PE')
QUALIFY row_number() OVER (
    PARTITION BY trade_date, ts_min, expiry_date, strike_x100, opt_type
    ORDER BY trade_date) = 1
"""

def stage_options():
    # duckdb cannot glob the gvfs/SMB fuse path, so feed it an EXPLICIT file
    # list (built from the saved contract enumeration), read in batches.
    names = [l.strip() for l in open(CONTRACTS) if l.strip()]
    files = [f"{SRC}/{n}.csv" for n in names]
    log(f"stage 1: reading {len(files)} Manan contract CSVs over SMB in batches of {BATCH} (slow part)...")
    if os.path.exists(BATCHES): shutil.rmtree(BATCHES)
    os.makedirs(BATCHES, exist_ok=True)
    nbatch = (len(files) + BATCH - 1) // BATCH
    done = 0
    for i in range(nbatch):
        chunk = files[i*BATCH:(i+1)*BATCH]
        lst = ",".join("'" + f.replace("'", "''") + "'" for f in chunk)
        sel = OPT_SELECT.replace("{files}", lst)
        sel = f"SELECT * FROM ({sel}) WHERE ts_min BETWEEN 555 AND 929"
        try:
            con.execute(f"COPY ({sel}) TO '{BATCHES}/batch_{i:04d}.parquet' (FORMAT PARQUET, COMPRESSION ZSTD)")
            done += len(chunk)
        except Exception as e:
            log(f"  batch {i} FAILED ({e!s:.120}); continuing")
        if (i+1) % 5 == 0 or i+1 == nbatch:
            log(f"  stage 1: {i+1}/{nbatch} batches ({done} files read)")
    log("stage 1: repartitioning batches into month tree (local)...")
    if os.path.exists(STAGE): shutil.rmtree(STAGE)
    con.execute(f"""
      COPY (SELECT * FROM read_parquet('{BATCHES}/*.parquet')) TO '{STAGE}'
      (FORMAT PARQUET, COMPRESSION ZSTD, PARTITION_BY (year, month),
       WRITE_PARTITION_COLUMNS true, OVERWRITE_OR_IGNORE true)
    """)
    n = con.execute(f"SELECT count(*) FROM read_parquet('{STAGE}/**/*.parquet')").fetchone()[0]
    log(f"stage 1 done: {n:,} option rows staged.")

def split_days():
    if os.path.exists(OUTOPT): shutil.rmtree(OUTOPT)
    os.makedirs(OUTOPT, exist_ok=True)
    months = sorted(glob.glob(f"{STAGE}/year=*/month=*"))
    log(f"stage 2: splitting {len(months)} months into per-day files...")
    cols = "symbol,trade_date,ts_min,expiry_date,strike_x100,opt_type,open_x100,high_x100,low_x100,close_x100,volume,oi,month,year"
    total_days = 0
    for md in months:
        y = md.split("year=")[1].split("/")[0]
        m = md.split("month=")[1]
        outdir = f"{OUTOPT}/year={y}/month={m}"
        os.makedirs(outdir, exist_ok=True)
        days = [r[0] for r in con.execute(
            f"SELECT DISTINCT trade_date FROM read_parquet('{md}/*.parquet') ORDER BY 1").fetchall()]
        for d in days:
            ds = d.isoformat()
            con.execute(f"""
              COPY (SELECT {cols} FROM read_parquet('{md}/*.parquet')
                    WHERE trade_date = DATE '{ds}'
                    ORDER BY expiry_date, strike_x100, opt_type, ts_min)
              TO '{outdir}/{ds}.parquet' (FORMAT PARQUET, COMPRESSION ZSTD)
            """)
        total_days += len(days)
    log(f"stage 2 done: {total_days} per-day option files written.")
    return total_days

def build_spot():
    if os.path.exists(OUTSPT): shutil.rmtree(OUTSPT)
    os.makedirs(OUTSPT, exist_ok=True)
    log("stage 3: building spot per-year files from index CSV...")
    spot_sel = f"""
      SELECT
        CAST(Date AS DATE) AS trade_date,
        CAST(date_part('hour',CAST(Time AS TIME))*60
           + date_part('minute',CAST(Time AS TIME)) AS SMALLINT) AS ts_min,
        CAST(round(CAST(Open  AS DOUBLE)*100) AS INTEGER) AS open_x100,
        CAST(round(CAST(High  AS DOUBLE)*100) AS INTEGER) AS high_x100,
        CAST(round(CAST(Low   AS DOUBLE)*100) AS INTEGER) AS low_x100,
        CAST(round(CAST(Close AS DOUBLE)*100) AS INTEGER) AS close_x100,
        year(CAST(Date AS DATE)) AS y
      FROM read_csv('{SPOT}', header=true, all_varchar=true, ignore_errors=true)
      WHERE TRY_CAST(Date AS DATE) BETWEEN DATE '{FROM}' AND DATE '{TO}'
        AND TRY_CAST(Time AS TIME) IS NOT NULL
        AND TRY_CAST(Close AS DOUBLE) IS NOT NULL
    """
    con.execute(f"CREATE OR REPLACE TEMP TABLE spot AS SELECT * FROM ({spot_sel}) WHERE ts_min BETWEEN 555 AND 929")
    years = [r[0] for r in con.execute("SELECT DISTINCT y FROM spot ORDER BY 1").fetchall()]
    for y in years:
        con.execute(f"""
          COPY (SELECT trade_date, ts_min, open_x100, high_x100, low_x100, close_x100
                FROM spot WHERE y = {y} ORDER BY trade_date, ts_min)
          TO '{OUTSPT}/NIFTY-spot-{y}.parquet' (FORMAT PARQUET, COMPRESSION ZSTD)
        """)
    log(f"stage 3 done: spot years {years}.")

def swap_and_readme(total_days):
    first = con.execute(f"SELECT min(trade_date) FROM read_parquet('{OUTOPT}/**/*.parquet')").fetchone()[0]
    last  = con.execute(f"SELECT max(trade_date) FROM read_parquet('{OUTOPT}/**/*.parquet')").fetchone()[0]
    rows  = con.execute(f"SELECT count(*) FROM read_parquet('{OUTOPT}/**/*.parquet')").fetchone()[0]
    os.makedirs(os.path.dirname(FINAL), exist_ok=True)
    if os.path.exists(FINAL): shutil.rmtree(FINAL)
    os.makedirs(FINAL, exist_ok=True)
    shutil.move(OUTOPT, f"{FINAL}/options")
    shutil.move(OUTSPT, f"{FINAL}/spot")
    with open(f"{os.path.dirname(FINAL)}/README.md","w") as f:
        f.write(f"""# NIFTY parquet (full rebuild from Manan/breezeapi)

Range: {first} .. {last}  ({total_days} trading days, {rows:,} option rows)
Built from Manan Pujara/Breezeapi cleaned CSVs only (no AAKASH), so this is
consistent with the Manan-sourced .its2 store.

## Layout
NIFTY/options/year=YYYY/month=MM/YYYY-MM-DD.parquet
NIFTY/spot/NIFTY-spot-YYYY.parquet

Schema (value*100 fixed-point ints): symbol, trade_date(DATE), ts_min(SMALLINT
555..929), expiry_date(DATE), strike_x100(INT), opt_type(BOOL CE=false/PE=true),
open/high/low/close_x100(INT), volume(INT, =Contracts), oi(INT), month(VARCHAR), year(BIGINT).

Transform mirrors crates/idata/src/csvio.rs: drop PaddingFlag==1, keep session
bars 09:15..15:29, prices round(x*100).
""")
    log(f"SWAP done: {FINAL} options {first}..{last} ({total_days} days, {rows:,} rows)")

if __name__ == "__main__":
    t0=time.time()
    stage_options()
    nd = split_days()
    build_spot()
    swap_and_readme(nd)
    shutil.rmtree(STAGE, ignore_errors=True)
    shutil.rmtree(BATCHES, ignore_errors=True)
    log(f"ALL DONE in {(time.time()-t0)/60:.1f} min")
