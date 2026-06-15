#!/usr/bin/env python3
"""Parity test: intraday NIFTY+Midcap overlay vs the EOD combined-column formula.

Covers BOTH overlay modes — Spot and Hypothetical (cost) — since the EOD app's
Midcap MAE/MFE cost handling was recently revised. It takes the engine's
per-trade NIFTY P&L + leg MAE/MFE + Midcap entry/exit spot + (Rust-computed)
Midcap MAE/MFE, independently recomputes the EOD combined columns in Python
(midcap leg P&L incl. carry, rollover%, Net-MAE cross-pairing, NAV/peak/%DD,
Lowest-NAV + previous-peak Live-DD), and asserts the Rust overlay matches.

The Midcap MAE/MFE carry formula itself (carry always positive, no position
sign) is locked separately by the Rust unit test overlay_hypothetical_cost_mae_mfe.

Run:  python3 scripts/parity_midcap_overlay.py
"""
import json, sys, urllib.request

BASE = "http://localhost:8200"
TOL = 1e-6


def backtest(body):
    req = urllib.request.Request(BASE + "/backtest", data=json.dumps(body).encode(),
                                 headers={"content-type": "application/json"})
    return json.load(urllib.request.urlopen(req))


def eod_recompute(nifty_trades, overlay_trades, position, mode, cost):
    """Mirror EOD midcap_overlay combined columns from raw inputs."""
    by_id = {t["trade_id"]: t for t in nifty_trades}
    csign = 1.0 if position == "Sell" else -1.0
    nav, peak = 100.0, 100.0
    out = []
    for c in overlay_trades:
        nt = by_id[c["trade_id"]]
        n_pnl = nt["pnl_pct"]
        n_mae = sum(l["mae"] for l in nt["legs"])
        n_mfe = sum(l["mfe"] for l in nt["legs"])
        e, x = c["midcap_entry_spot"], c["midcap_exit_spot"]
        days = c["midcap_no_of_days"]
        raw_pct = (x - e) / e * 100.0 if e else 0.0
        sp_pct = -raw_pct if position == "Sell" else raw_pct
        roll_pct = csign * cost * days / 30.0 if mode == "hypothetical" else 0.0  # = csign*cost/100*days/30 *100
        midcap_leg = sp_pct + roll_pct
        combined = n_pnl + midcap_leg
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
                        midcap_rollover_pct=roll_pct, combined_net_pct=combined,
                        combined_final_mae=final_mae, combined_cumulative=nav,
                        combined_peak=peak, combined_dd_pct=dd,
                        combined_lowest_nav=lowest, combined_live_dd=live_dd))
    return out


def run_case(position, mode, cost):
    leg = lambda opt: {"opt_type": opt, "side": "Sell", "lots": 1, "expiry": "Weekly",
                       "strike": "Atm", "entry": {"days_before_expiry": 1, "minute_of_day": 560},
                       "exit": {"days_before_expiry": 0, "minute_of_day": 915},
                       "stop": {"sl": None, "target": None, "trail": None}}
    body = {"strategy": {"symbol": "NIFTY", "lot_size": 75, "slippage_pct": 0,
                         "legs": [leg("Ce"), leg("Pe")]},
            "from": "2025-04-20", "to": "2026-02-06",
            "midcap": {"symbol": "NIFTYMIDCAP100", "mode": mode, "position": position, "cost": cost}}
    d = backtest(body)
    ov = d.get("overlay")
    assert ov and ov["trades"], "no overlay returned"
    exp = eod_recompute(d["trades"], ov["trades"], position, mode, cost)
    cols = ["midcap_leg_pnl_pct", "midcap_rollover_pct", "combined_net_pct",
            "combined_final_mae", "combined_cumulative", "combined_peak",
            "combined_dd_pct", "combined_lowest_nav", "combined_live_dd"]
    worst = {col: 0.0 for col in cols}
    fails = 0
    for got, want in zip(ov["trades"], exp):
        for col in cols:
            diff = abs(got[col] - want[col])
            worst[col] = max(worst[col], diff)
            if diff > TOL:
                fails += 1
                if fails <= 5:
                    print(f"    MISMATCH t{got['trade_id']} {col}: rust={got[col]:.6f} eod={want[col]:.6f}")
    label = f"{position} / {mode} / cost={cost}"
    mx = max(worst.values())
    print(f"  {label:34s} trades={len(ov['trades']):3d}  max_diff={mx:.2e}  {'PASS' if fails == 0 else 'FAIL'}")
    return fails == 0


def main():
    cases = [("Sell", "spot", 0.0), ("Buy", "spot", 0.0),
             ("Sell", "hypothetical", 12.0), ("Buy", "hypothetical", 12.0)]
    ok = all(run_case(*c) for c in cases)
    print("\nPARITY PASS — intraday overlay matches EOD across all modes." if ok
          else "\nPARITY FAIL.")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
