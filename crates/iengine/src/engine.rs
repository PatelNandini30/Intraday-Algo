//! Single-strategy intraday backtest (Phase 2 core).
//!
//! Schedules each trade by EOD DTE math, fills at the 1-minute candle close of
//! the entry/exit time, applies EOD slippage, and computes per-leg P&L. SL/
//! target/trail, re-entry, premium strike modes and analytics arrive in later
//! phases. Pure + deterministic: no I/O beyond the read-only `DataStore`.

use chrono::NaiveDate;

use idata::calendar::ExpiryKind;
use idata::dates::to_days;
use idata::types::{OptType, PosSide};
use idata::DataStore;

use crate::strategy::{ExpiryType, Leg, StrikeMode, Strategy};

/// Why a trade leg exited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    /// Scheduled time/DTE exit.
    Time,
}

/// One priced leg of one trade.
#[derive(Debug, Clone)]
pub struct TradeLegRow {
    pub trade_id: u32,
    pub leg_id: u32,
    pub entry_date: NaiveDate,
    pub exit_date: NaiveDate,
    pub expiry: NaiveDate,
    pub opt: OptType,
    pub side: PosSide,
    pub strike_x100: i64,
    pub qty: i64,
    pub entry_minute: u16,
    pub exit_minute: u16,
    pub entry_spot_x100: i64,
    pub exit_spot_x100: i64,
    pub raw_entry_x100: i64,
    pub raw_exit_x100: i64,
    pub entry_x100: i64,
    pub exit_x100: i64,
    /// Per-unit P&L in price-points (`*100`). Rupee P&L = this/100 * qty.
    pub net_pnl_x100: i64,
    pub exit_reason: ExitReason,
}

/// Backtest output.
#[derive(Debug, Default)]
pub struct BacktestResult {
    pub rows: Vec<TradeLegRow>,
    /// Trades skipped for missing entry/exit/spot data.
    pub skipped: u32,
}

/// Apply EOD-identical slippage to a price (`*100`).
fn apply_slippage(px_x100: i64, side: PosSide, is_entry: bool, pct: f64) -> i64 {
    let p = pct.clamp(0.0, 100.0) / 100.0;
    let is_sell = side == PosSide::Sell;
    let factor = if is_entry {
        if is_sell {
            1.0 - p
        } else {
            1.0 + p
        }
    } else if is_sell {
        1.0 + p
    } else {
        1.0 - p
    };
    (px_x100 as f64 * factor).round() as i64
}

/// Index of the strike nearest to `v` in an ascending list.
fn nearest_idx(strikes: &[i64], v: i64) -> Option<usize> {
    if strikes.is_empty() {
        return None;
    }
    let p = strikes.partition_point(|s| *s < v);
    if p == 0 {
        Some(0)
    } else if p >= strikes.len() {
        Some(strikes.len() - 1)
    } else if v - strikes[p - 1] <= strikes[p] - v {
        Some(p - 1)
    } else {
        Some(p)
    }
}

/// Resolve a leg's strike off the real ladder for an expiry.
fn resolve_strike(
    strikes: &[i64],
    spot_x100: i64,
    opt: OptType,
    mode: StrikeMode,
) -> Option<i64> {
    let atm = nearest_idx(strikes, spot_x100)?;
    let idx: Option<usize> = match mode {
        StrikeMode::Atm => Some(atm),
        StrikeMode::Otm(n) => match opt {
            OptType::Ce => atm.checked_add(n as usize),
            OptType::Pe => atm.checked_sub(n as usize),
        },
        StrikeMode::Itm(n) => match opt {
            OptType::Ce => atm.checked_sub(n as usize),
            OptType::Pe => atm.checked_add(n as usize),
        },
        StrikeMode::PctOfAtm { pct, dir } => {
            let target = (spot_x100 as f64 * (1.0 + dir as f64 * pct / 100.0)).round() as i64;
            return nearest_idx(strikes, target).map(|i| strikes[i]);
        }
    };
    idx.and_then(|i| strikes.get(i).copied())
}

/// Expiries to iterate for a leg's expiry type, within the window where the
/// entry day falls in `[from, to]`.
fn cycle_expiries(store: &DataStore, leg: &Leg) -> anyhow::Result<Vec<NaiveDate>> {
    let cal = store.expiries();
    let all: Vec<NaiveDate> = match leg.expiry {
        ExpiryType::Weekly => cal.all().to_vec(),
        ExpiryType::Monthly => cal
            .all()
            .iter()
            .copied()
            .filter(|e| cal.kind(*e) == Some(ExpiryKind::Monthly))
            .collect(),
        ExpiryType::NextWeekly | ExpiryType::NextMonthly => {
            anyhow::bail!("NEXT_WEEKLY/NEXT_MONTHLY land in Phase 3")
        }
    };
    Ok(all)
}

/// Run a backtest over `[from, to]`.
pub fn run_backtest(
    store: &DataStore,
    strat: &Strategy,
    from: NaiveDate,
    to: NaiveDate,
) -> anyhow::Result<BacktestResult> {
    anyhow::ensure!(!strat.legs.is_empty(), "strategy has no legs");
    let trading = store.trading();
    let mut result = BacktestResult::default();
    let mut trade_id: u32 = 0;

    // Phase 2: the trade cycle is driven by leg[0]'s expiry type; all legs use
    // that expiry. Per-leg expiry types arrive in Phase 3.
    let expiries = cycle_expiries(store, &strat.legs[0])?;

    for expiry in expiries {
        // Anchor on leg[0]'s entry day to gate the window.
        let anchor = match trading.trading_day_before(expiry, strat.legs[0].entry.days_before_expiry)
        {
            Some(d) => d,
            None => continue,
        };
        if anchor < from || anchor > to {
            continue;
        }

        trade_id += 1;
        let mut pending: Vec<TradeLegRow> = Vec::with_capacity(strat.legs.len());
        let mut ok = true;

        for (li, leg) in strat.legs.iter().enumerate() {
            let entry_day = match trading.trading_day_before(expiry, leg.entry.days_before_expiry) {
                Some(d) => d,
                None => {
                    ok = false;
                    break;
                }
            };
            let exit_day = match trading.trading_day_before(expiry, leg.exit.days_before_expiry) {
                Some(d) => d,
                None => {
                    ok = false;
                    break;
                }
            };
            if exit_day < entry_day {
                ok = false;
                break;
            }
            let (entry_bar, exit_bar) = match (leg.entry.bar(), leg.exit.bar()) {
                (Some(a), Some(b)) => (a, b),
                _ => {
                    ok = false;
                    break;
                }
            };

            let entry_snap = match store.day(entry_day) {
                Some(s) => s,
                None => {
                    ok = false;
                    break;
                }
            };
            let exit_snap = match store.day(exit_day) {
                Some(s) => s,
                None => {
                    ok = false;
                    break;
                }
            };

            let exp_days = to_days(expiry);
            let entry_spot = match entry_snap.spot_bar(entry_bar) {
                Some(s) => s[3] as i64, // close
                None => {
                    ok = false;
                    break;
                }
            };
            let exit_spot = exit_snap.spot_bar(exit_bar).map(|s| s[3] as i64).unwrap_or(0);

            let strikes = entry_snap.strikes_for(exp_days);
            let strike = match resolve_strike(strikes, entry_spot, leg.opt_type, leg.strike) {
                Some(s) => s,
                None => {
                    ok = false;
                    break;
                }
            };

            let raw_entry = match entry_snap.contract_bar(exp_days, strike, leg.opt_type, entry_bar)
            {
                Some(b) => b.close as i64,
                None => {
                    ok = false;
                    break;
                }
            };
            let raw_exit = match exit_snap.contract_bar(exp_days, strike, leg.opt_type, exit_bar) {
                Some(b) => b.close as i64,
                None => {
                    ok = false;
                    break;
                }
            };

            let entry_px = apply_slippage(raw_entry, leg.side, true, strat.slippage_pct);
            let exit_px = apply_slippage(raw_exit, leg.side, false, strat.slippage_pct);
            let net = match leg.side {
                PosSide::Sell => entry_px - exit_px,
                PosSide::Buy => exit_px - entry_px,
            };

            pending.push(TradeLegRow {
                trade_id,
                leg_id: li as u32 + 1,
                entry_date: entry_day,
                exit_date: exit_day,
                expiry,
                opt: leg.opt_type,
                side: leg.side,
                strike_x100: strike,
                qty: leg.lots as i64 * strat.lot_size,
                entry_minute: leg.entry.minute_of_day,
                exit_minute: leg.exit.minute_of_day,
                entry_spot_x100: entry_spot,
                exit_spot_x100: exit_spot,
                raw_entry_x100: raw_entry,
                raw_exit_x100: raw_exit,
                entry_x100: entry_px,
                exit_x100: exit_px,
                net_pnl_x100: net,
                exit_reason: ExitReason::Time,
            });
        }

        if ok {
            result.rows.append(&mut pending);
        } else {
            trade_id -= 1; // roll back the id; trade dropped
            result.skipped += 1;
        }
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use idata::dates::to_days;
    use idata::snapshot::{Bar, DaySnapshotBuilder};
    use idata::types::{BARS_PER_DAY, SESSION_START_MIN};
    use idata::DataStore;
    use std::path::PathBuf;

    use crate::strategy::TimingSpec;

    fn tmp_root(tag: &str) -> PathBuf {
        let pid = std::process::id();
        let p = std::env::temp_dir().join(format!("iengine_{tag}_{pid}"));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn single_leg_atm_sell_weekly() {
        let root = tmp_root("sl");
        let snap_dir = root.join("NIFTY/snapshots");
        std::fs::create_dir_all(&snap_dir).unwrap();

        let entry_day = d(2025, 1, 29); // Wed
        let exit_day = d(2025, 1, 30); // Thu = expiry
        let expiry = exit_day;
        let exp_days = to_days(expiry);
        let entry_bar = 12u16; // 09:27
        let exit_bar = 360u16; // 15:15

        // Entry-day snapshot: spot 23010 → ATM 23000; CE@23000 close 100.50.
        let mut e = DaySnapshotBuilder::new("NIFTY", to_days(entry_day), BARS_PER_DAY, SESSION_START_MIN);
        e.set_spot(entry_bar, 2_301_000, 2_302_000, 2_300_000, 2_301_000);
        e.set_contract(exp_days, 2_300_000, OptType::Ce, entry_bar, Bar { open: 10000, high: 10200, low: 9900, close: 10050, volume: 500 });
        e.set_contract(exp_days, 2_305_000, OptType::Ce, entry_bar, Bar { open: 8000, high: 8100, low: 7900, close: 8050, volume: 200 });
        e.write(&snap_dir.join("2025-01-29.its2")).unwrap();

        // Exit-day snapshot: CE@23000 close 20.00.
        let mut x = DaySnapshotBuilder::new("NIFTY", to_days(exit_day), BARS_PER_DAY, SESSION_START_MIN);
        x.set_spot(exit_bar, 2_310_000, 2_311_000, 2_309_000, 2_310_000);
        x.set_contract(exp_days, 2_300_000, OptType::Ce, exit_bar, Bar { open: 2100, high: 2200, low: 1950, close: 2000, volume: 800 });
        x.write(&snap_dir.join("2025-01-30.its2")).unwrap();

        std::fs::write(
            root.join("NIFTY/expiries.json"),
            serde_json::to_vec(&serde_json::json!({"0": "2025-01-30"})).unwrap(),
        )
        .unwrap();

        let store = DataStore::open(&root, "NIFTY").unwrap();
        let strat = Strategy {
            symbol: "NIFTY".into(),
            lot_size: 50,
            slippage_pct: 0.0,
            legs: vec![Leg {
                opt_type: OptType::Ce,
                side: PosSide::Sell,
                lots: 1,
                expiry: ExpiryType::Weekly,
                strike: StrikeMode::Atm,
                entry: TimingSpec { days_before_expiry: 1, minute_of_day: 9 * 60 + 27 },
                exit: TimingSpec { days_before_expiry: 0, minute_of_day: 15 * 60 + 15 },
            }],
        };

        let res = run_backtest(&store, &strat, d(2025, 1, 1), d(2025, 1, 31)).unwrap();
        assert_eq!(res.rows.len(), 1);
        let r = &res.rows[0];
        assert_eq!(r.strike_x100, 2_300_000); // ATM resolved off the ladder
        assert_eq!(r.entry_x100, 10050);
        assert_eq!(r.exit_x100, 2000);
        // SELL: entry - exit = 100.50 - 20.00 = 80.50
        assert_eq!(r.net_pnl_x100, 8050);
        assert_eq!(r.qty, 50);
        assert_eq!(r.entry_date, entry_day);
        assert_eq!(r.exit_date, exit_day);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn slippage_directions() {
        // SELL entry worse (lower), exit worse (higher); 1% slippage.
        assert_eq!(apply_slippage(10000, PosSide::Sell, true, 1.0), 9900);
        assert_eq!(apply_slippage(10000, PosSide::Sell, false, 1.0), 10100);
        // BUY entry worse (higher), exit worse (lower).
        assert_eq!(apply_slippage(10000, PosSide::Buy, true, 1.0), 10100);
        assert_eq!(apply_slippage(10000, PosSide::Buy, false, 1.0), 9900);
    }

    #[test]
    fn nearest_and_offsets() {
        let strikes = [2_295_000i64, 2_300_000, 2_305_000, 2_310_000];
        assert_eq!(nearest_idx(&strikes, 2_301_000), Some(1)); // 23000 closer
        assert_eq!(resolve_strike(&strikes, 2_301_000, OptType::Ce, StrikeMode::Otm(1)), Some(2_305_000));
        assert_eq!(resolve_strike(&strikes, 2_301_000, OptType::Pe, StrikeMode::Otm(1)), Some(2_295_000));
        assert_eq!(resolve_strike(&strikes, 2_301_000, OptType::Ce, StrikeMode::Itm(1)), Some(2_295_000));
    }
}
