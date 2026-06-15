#!/usr/bin/env python3
"""Parity test: intraday NIFTY+Midcap overlay vs the EOD combined-column formula.

The intraday engine and the EOD app run on different bars (1-min vs EOD), so this
verifies LOGIC parity, not identical numbers: it takes the engine's per-trade
NIFTY P&L + leg MAE/MFE + the Midcap entry/exit spot, independently recomputes
the EOD `excel_builder` combined columns in Python, and asserts the Rust overlay
matches every column (Midcap leg P&L, Combined Net %, Net-MAE cross-pairing,
NAV/peak/%DD, Lowest-NAV and Actual-Live-DD with the previous-peak rule).

Run:  python3 scripts/parity_midcap_overlay.py
"""
import json, sys, urllib.request

BASE = "http://localhost:8200"
TOL = 1e-6


def backtest(body):
    req = urllib.request.Request(BASE + "/backtest", data=json.dumps(body).encode(),
                                 headers={"content-type": "application/json"})
    return json.load(urllib.request.urlopen(req))


def eod_recompute(nifty_trades, overlay_trades, position):
    """Mirror EOD excel_builder combined columns from raw inputs."""
    by_id = {t["trade_id"]: t for t in nifty_trades}
    nav, peak = 100.0, 100.0
    out = []
    for c in overlay_trades:
        nt = by_id[c["trade_id"]]
        n_pnl = nt["pnl_pct"]
        n_mae = sum(l["mae"] for l in nt["legs"])          # Σ NIFTY leg MAE
        n_mfe = sum(l["mfe"] for l in nt["legs"])          # Σ NIFTY leg MFE
        e, x = c["midcap_entry_spot"], c["midcap_exit_spot"]
        # Midcap leg P&L % (spot mode): SELL profits when index falls.
        raw = (x - e) / e * 100.0 if e else 0.0
        midcap_leg = -raw if position == "Sell" else raw
        combined = n_pnl + midcap_leg
        # Net-MAE cross-pairing (Midcap MFE + NIFTY MAE) / (Midcap MAE + NIFTY MFE).
        nm1 = c["midcap_mfe"] + n_mae
        nm2 = c["midcap_mae"] + n_mfe
        final_mae = min(nm1, nm2, combined)
        prev_nav, prev_peak = nav, peak
        nav = prev_nav * (1 + combined / 100.0)
        peak = max(prev_peak, nav)
        dd = (nav / peak - 1) * 100.0 if peak else 0.0
        lowest = prev_nav * (1 + final_mae / 100.0)
        live_dd = (lowest / prev_peak - 1) * 100.0 if prev_peak else 0.0
        out.append(dict(trade_id=c["trade_id"], midcap_leg_pnl_pct=midcap_leg,
                        combined_net_pct=combined, combined_final_mae=final_mae,
                        combined_cumulative=nav, combined_peak=peak, combined_dd_pct=dd,
                        combined_lowest_nav=lowest, combined_live_dd=live_dd))
    return out


def main():
    leg = lambda opt: {"opt_type": opt, "side": "Sell", "lots": 1, "expiry": "Weekly",
                       "strike": "Atm", "entry": {"days_before_expiry": 1, "minute_of_day": 560},
                       "exit": {"days_before_expiry": 0, "minute_of_day": 915},
                       "stop": {"sl": None, "target": None, "trail": None}}
    position = "Sell"
    body = {"strategy": {"symbol": "NIFTY", "lot_size": 75, "slippage_pct": 0,
                         "legs": [leg("Ce"), leg("Pe")]},
            "from": "2025-04-20", "to": "2026-02-06",
            "midcap": {"symbol": "NIFTYMIDCAP100", "mode": "spot", "position": position, "cost": 0.0}}
    d = backtest(body)
    ov = d.get("overlay")
    assert ov and ov["trades"], "no overlay returned"
    exp = eod_recompute(d["trades"], ov["trades"], position)

    cols = ["midcap_leg_pnl_pct", "combined_net_pct", "combined_final_mae",
            "combined_cumulative", "combined_peak", "combined_dd_pct",
            "combined_lowest_nav", "combined_live_dd"]
    n = len(ov["trades"])
    fails = 0
    worst = {c: 0.0 for c in cols}
    for got, want in zip(ov["trades"], exp):
        for c in cols:
            diff = abs(got[c] - want[c])
            worst[c] = max(worst[c], diff)
            if diff > TOL:
                fails += 1
                if fails <= 8:
                    print(f"  MISMATCH t{got['trade_id']} {c}: rust={got[c]:.6f} eod={want[c]:.6f} d={diff:.2e}")
    print(f"\noverlay trades checked: {n}")
    print("max abs diff per column:")
    for c in cols:
        print(f"  {c:24s} {worst[c]:.2e}")
    if fails == 0:
        print(f"\nPARITY PASS — all {n} combined trades match the EOD formula across {len(cols)} columns (tol {TOL}).")
        return 0
    print(f"\nPARITY FAIL — {fails} mismatches.")
    return 1


if __name__ == "__main__":
    sys.exit(main())
