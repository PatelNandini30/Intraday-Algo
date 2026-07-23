//! Pure-Rust Black-Scholes greeks for delta-based strike selection.
//!
//! No external math crate and no `idata` dependency — just `std` f64 ops and an
//! inlined standard-normal CDF (Zelen & Severo, Abramowitz-Stegun 26.2.17,
//! ~7.5e-8 abs error). Used to back-solve implied volatility from an option's
//! traded premium and then compute delta, so a strike can be picked by |delta|.
//!
//! Conventions: continuous compounding, `T` in years (365-day count), option
//! premium in the same units as strike/spot (rupees). Delta is fairly
//! insensitive to the exact rate/day-count near ATM, so approximations here are
//! deliberately simple and robust rather than maximally precise.

use idata::types::OptType;

/// Trading minutes in a session (09:15..=15:29 inclusive) — see `idata` types.
const TRADING_MIN_PER_DAY: f64 = 375.0;
/// Session close minute-of-day (15:30) used as the intraday expiry cut-off.
const SESSION_END_MIN: f64 = 930.0;
/// Floor for time-to-expiry (years) so BS/IV stay finite on expiry day.
const MIN_T_YEARS: f64 = 1.0e-6;

/// Black-Scholes parameters carried through strike resolution.
#[derive(Debug, Clone, Copy)]
pub struct BsParams {
    /// Annualised risk-free rate (e.g. 0.065).
    pub r: f64,
    /// Annualised dividend yield (0.0 for index options).
    pub q: f64,
}

/// Standard-normal PDF.
#[inline]
fn norm_pdf(x: f64) -> f64 {
    const INV_SQRT_2PI: f64 = 0.398_942_280_401_432_7;
    INV_SQRT_2PI * (-0.5 * x * x).exp()
}

/// Standard-normal CDF via Zelen & Severo (A&S 26.2.17).
pub fn norm_cdf(x: f64) -> f64 {
    let neg = x < 0.0;
    let ax = x.abs();
    let t = 1.0 / (1.0 + 0.231_641_9 * ax);
    let poly = t
        * (0.319_381_530
            + t * (-0.356_563_782
                + t * (1.781_477_937 + t * (-1.821_255_978 + t * 1.330_274_429))));
    let cdf = 1.0 - norm_pdf(ax) * poly;
    if neg {
        1.0 - cdf
    } else {
        cdf
    }
}

/// `d1` term of the Black-Scholes formula. Requires `sigma > 0`, `t > 0`.
#[inline]
fn d1(s: f64, k: f64, t: f64, p: BsParams, sigma: f64) -> f64 {
    ((s / k).ln() + (p.r - p.q + 0.5 * sigma * sigma) * t) / (sigma * t.sqrt())
}

/// Black-Scholes theoretical option price.
pub fn bs_price(s: f64, k: f64, t: f64, p: BsParams, sigma: f64, opt: OptType) -> f64 {
    if t <= 0.0 || sigma <= 0.0 || s <= 0.0 || k <= 0.0 {
        // Intrinsic value fallback.
        return match opt {
            OptType::Ce => (s - k).max(0.0),
            OptType::Pe => (k - s).max(0.0),
        };
    }
    let dd1 = d1(s, k, t, p, sigma);
    let dd2 = dd1 - sigma * t.sqrt();
    let disc_r = (-p.r * t).exp();
    let disc_q = (-p.q * t).exp();
    match opt {
        OptType::Ce => s * disc_q * norm_cdf(dd1) - k * disc_r * norm_cdf(dd2),
        OptType::Pe => k * disc_r * norm_cdf(-dd2) - s * disc_q * norm_cdf(-dd1),
    }
}

/// Black-Scholes vega (same for calls and puts). Per unit of sigma (not %).
pub fn vega(s: f64, k: f64, t: f64, p: BsParams, sigma: f64) -> f64 {
    if t <= 0.0 || sigma <= 0.0 || s <= 0.0 || k <= 0.0 {
        return 0.0;
    }
    let dd1 = d1(s, k, t, p, sigma);
    s * (-p.q * t).exp() * norm_pdf(dd1) * t.sqrt()
}

/// Black-Scholes delta. Call in `(0,1)`, put in `(-1,0)`.
pub fn bs_delta(s: f64, k: f64, t: f64, p: BsParams, sigma: f64, opt: OptType) -> f64 {
    if t <= 0.0 || sigma <= 0.0 || s <= 0.0 || k <= 0.0 {
        // Degenerate: step function around the strike.
        return match opt {
            OptType::Ce => {
                if s > k {
                    1.0
                } else {
                    0.0
                }
            }
            OptType::Pe => {
                if s < k {
                    -1.0
                } else {
                    0.0
                }
            }
        };
    }
    let disc_q = (-p.q * t).exp();
    let dd1 = d1(s, k, t, p, sigma);
    match opt {
        OptType::Ce => disc_q * norm_cdf(dd1),
        OptType::Pe => disc_q * (norm_cdf(dd1) - 1.0),
    }
}

/// Back-solve implied volatility from a traded premium. Newton-Raphson seeded at
/// σ=0.30 with a bisection fallback on `[1e-3, 5.0]` when vega is tiny or Newton
/// escapes the bracket. Returns `None` when the price is below intrinsic or no
/// root is found.
pub fn implied_vol(price: f64, s: f64, k: f64, t: f64, p: BsParams, opt: OptType) -> Option<f64> {
    if t <= 0.0 || s <= 0.0 || k <= 0.0 || price <= 0.0 {
        return None;
    }
    // Below-intrinsic prices have no positive-vol solution.
    let intrinsic = match opt {
        OptType::Ce => (s * (-p.q * t).exp() - k * (-p.r * t).exp()).max(0.0),
        OptType::Pe => (k * (-p.r * t).exp() - s * (-p.q * t).exp()).max(0.0),
    };
    if price < intrinsic - 1e-6 {
        return None;
    }

    let lo0 = 1.0e-3;
    let hi0 = 5.0;
    // Newton-Raphson.
    let mut sigma = 0.30_f64;
    for _ in 0..50 {
        let model = bs_price(s, k, t, p, sigma, opt);
        let diff = model - price;
        if diff.abs() < 1e-6 {
            return Some(sigma.clamp(lo0, hi0));
        }
        let v = vega(s, k, t, p, sigma);
        if v < 1e-8 {
            break; // fall through to bisection
        }
        let step = diff / v;
        sigma -= step;
        if !(sigma.is_finite()) || sigma <= lo0 || sigma >= hi0 {
            break;
        }
    }

    // Bisection fallback on the price-monotone-in-sigma bracket.
    let mut lo = lo0;
    let mut hi = hi0;
    let f = |sig: f64| bs_price(s, k, t, p, sig, opt) - price;
    let mut flo = f(lo);
    let fhi = f(hi);
    if flo * fhi > 0.0 {
        return None; // price outside the [lo,hi] achievable band
    }
    for _ in 0..100 {
        let mid = 0.5 * (lo + hi);
        let fmid = f(mid);
        if fmid.abs() < 1e-6 || (hi - lo) < 1e-7 {
            return Some(mid);
        }
        if flo * fmid <= 0.0 {
            hi = mid;
        } else {
            lo = mid;
            flo = fmid;
        }
    }
    Some(0.5 * (lo + hi))
}

/// Convert (trade date, expiry date, current minute-of-day) to a time-to-expiry
/// in years (365-day count), including the fraction of the current trading day
/// still remaining before the 15:30 cut-off. Floored at `MIN_T_YEARS` so
/// expiry-day resolution stays finite.
pub fn year_fraction(date_days: i32, exp_days: i32, now_min: u16) -> f64 {
    let whole_days = (exp_days - date_days).max(0) as f64;
    let rem_frac = ((SESSION_END_MIN - now_min as f64).max(0.0)) / TRADING_MIN_PER_DAY;
    ((whole_days + rem_frac) / 365.0).max(MIN_T_YEARS)
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: BsParams = BsParams { r: 0.065, q: 0.0 };

    #[test]
    fn norm_cdf_midpoint() {
        assert!((norm_cdf(0.0) - 0.5).abs() < 1e-9);
        assert!((norm_cdf(1.96) - 0.975).abs() < 1e-3);
        assert!((norm_cdf(-1.96) - 0.025).abs() < 1e-3);
    }

    #[test]
    fn iv_roundtrip() {
        // Price at a known sigma, then recover it.
        let (s, k, t, sigma) = (20000.0, 20000.0, 0.05, 0.18);
        let px = bs_price(s, k, t, P, sigma, OptType::Ce);
        let iv = implied_vol(px, s, k, t, P, OptType::Ce).unwrap();
        assert!((iv - sigma).abs() < 1e-3, "iv={iv} sigma={sigma}");
    }

    #[test]
    fn atm_delta_near_half() {
        // ATM, short-dated: call delta a touch above 0.5, put a touch above -0.5.
        let (s, k, t) = (20000.0, 20000.0, 0.02);
        let px_c = bs_price(s, k, t, P, 0.15, OptType::Ce);
        let iv_c = implied_vol(px_c, s, k, t, P, OptType::Ce).unwrap();
        let dc = bs_delta(s, k, t, P, iv_c, OptType::Ce);
        assert!((0.50..=0.56).contains(&dc), "call delta {dc}");
        let px_p = bs_price(s, k, t, P, 0.15, OptType::Pe);
        let iv_p = implied_vol(px_p, s, k, t, P, OptType::Pe).unwrap();
        let dp = bs_delta(s, k, t, P, iv_p, OptType::Pe);
        assert!((-0.50..=-0.44).contains(&dp), "put delta {dp}");
    }

    #[test]
    fn deep_itm_otm_delta() {
        let (t, sigma) = (0.05, 0.20);
        // Deep ITM call → delta → 1; deep OTM call → delta → 0.
        let d_itm = bs_delta(25000.0, 20000.0, t, P, sigma, OptType::Ce);
        let d_otm = bs_delta(15000.0, 20000.0, t, P, sigma, OptType::Ce);
        assert!(d_itm > 0.95, "itm {d_itm}");
        assert!(d_otm < 0.05, "otm {d_otm}");
    }

    #[test]
    fn year_fraction_positive_on_expiry_day() {
        // Expiry today, near close → tiny but positive.
        let yf = year_fraction(100, 100, 925);
        assert!(yf >= MIN_T_YEARS && yf < 0.001, "yf={yf}");
        // 5 days out → ~5/365.
        let yf5 = year_fraction(100, 105, 555);
        assert!((yf5 - 5.0 / 365.0).abs() < 0.005, "yf5={yf5}");
    }
}
