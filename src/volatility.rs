//! Volatility surfaces and historical state computed from caller-supplied quotes, never a remote chain.
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

pub const METHOD_VERSION: i16 = 1;
/// Start of the Deribit backfill (DVOL and perpetual closes).
pub const HISTORY_START: i64 = 1_640_995_200; // 2022-01-01T00:00:00Z
const HOUR: i64 = 3600;
const DAY: i64 = 86_400;
/// A percentile needs this many daily values; before that the metric is "insufficient_history".
pub const MIN_DAYS: usize = 45;
/// Percentiles use the trailing year; with fewer days they are "provisional".
pub const FULL_DAYS: usize = 365;
const HOURS_PER_YEAR: f64 = 24.0 * 365.0;
/// Expiries closer than this are left out of constant-maturity interpolation (pin noise).
const MIN_EXPIRY_DAYS: f64 = 2.0;
/// Chain rows newer than this before the hour end describe the hour.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quote {
    pub strike: f64,
    pub call: bool,
    /// Mark IV in percent.
    pub iv: f64,
    pub delta: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExpiryVol {
    /// Years to expiry.
    pub t: f64,
    pub fwd: f64,
    pub atm: f64,
    pub c25: Option<f64>,
    pub p25: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ConstantMaturity {
    pub atm: Option<f64>,
    pub rr25: Option<f64>,
    pub fly25: Option<f64>,
}

/// Deribit expiry label ("7NOV26", "27NOV26") to its settlement time, 08:00 UTC.
pub fn parse_expiry(label: &str) -> Option<i64> {
    let label = label.trim().to_ascii_uppercase();
    let split = label.find(|c: char| c.is_ascii_alphabetic())?;
    let (day, rest) = label.split_at(split);
    if rest.len() != 5 {
        return None;
    }
    let (mon, yy) = rest.split_at(3);
    let month = [
        "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
    ]
    .iter()
    .position(|m| *m == mon)? as u32
        + 1;
    let date = NaiveDate::from_ymd_opt(2000 + yy.parse::<i32>().ok()?, month, day.parse().ok()?)?;
    Some(date.and_hms_opt(8, 0, 0)?.and_utc().timestamp())
}

/// One expiry's ATM IV (linear in log-strike over the out-of-the-money smile) and the 25-delta
/// call and put IVs (linear in delta). `None` when the forward is outside the quoted strikes.
pub fn expiry_vol(quotes: &[Quote], fwd: f64, t: f64) -> Option<ExpiryVol> {
    if !(fwd > 0.0) || !(t > 0.0) {
        return None;
    }
    let mut by_strike: BTreeMap<i64, (f64, Option<f64>, Option<f64>)> = BTreeMap::new();
    for q in quotes.iter().filter(|q| q.iv > 0.0 && q.strike > 0.0) {
        let e = by_strike
            .entry((q.strike * 1e6) as i64)
            .or_insert((q.strike, None, None));
        if q.call {
            e.1 = Some(q.iv);
        } else {
            e.2 = Some(q.iv);
        }
    }
    let smile: Vec<(f64, f64)> = by_strike
        .values()
        .filter_map(|(k, c, p)| {
            let otm = if *k >= fwd { c.or(*p) } else { p.or(*c) };
            otm.map(|iv| (k.ln(), iv))
        })
        .collect();
    let x = fwd.ln();
    let atm = smile.windows(2).find_map(|w| {
        let ((x0, y0), (x1, y1)) = (w[0], w[1]);
        (x0 <= x && x <= x1 && x1 > x0).then(|| y0 + (y1 - y0) * (x - x0) / (x1 - x0))
    })?;
    let at_delta = |call: bool, target: f64| -> Option<f64> {
        let mut pts: Vec<(f64, f64)> = quotes
            .iter()
            .filter(|q| q.call == call && q.iv > 0.0 && q.delta.is_finite())
            .map(|q| (q.delta, q.iv))
            .collect();
        pts.sort_by(|a, b| a.0.total_cmp(&b.0));
        pts.windows(2).find_map(|w| {
            let ((d0, v0), (d1, v1)) = (w[0], w[1]);
            (d0 <= target && target <= d1 && d1 > d0)
                .then(|| v0 + (v1 - v0) * (target - d0) / (d1 - d0))
        })
    };
    Some(ExpiryVol {
        t,
        fwd,
        atm,
        c25: at_delta(true, 0.25),
        p25: at_delta(false, -0.25),
    })
}

/// Constant-maturity values at `days`: ATM IV by linear interpolation of total variance in time,
/// risk reversal (call minus put, vol points) and butterfly linear in time. No extrapolation.
pub fn constant_maturity(expiries: &[ExpiryVol], days: f64) -> ConstantMaturity {
    let tau = days / 365.0;
    let mut e: Vec<&ExpiryVol> = expiries
        .iter()
        .filter(|e| e.t * 365.0 >= MIN_EXPIRY_DAYS)
        .collect();
    e.sort_by(|a, b| a.t.total_cmp(&b.t));
    let Some(i) = e.windows(2).position(|w| w[0].t <= tau && tau <= w[1].t) else {
        return ConstantMaturity::default();
    };
    let (a, b) = (e[i], e[i + 1]);
    let wgt = if b.t > a.t {
        (tau - a.t) / (b.t - a.t)
    } else {
        0.0
    };
    let var = |x: &ExpiryVol| (x.atm / 100.0).powi(2) * x.t;
    let w = var(a) + (var(b) - var(a)) * wgt;
    let atm = (w > 0.0).then(|| (w / tau).sqrt() * 100.0);
    let lin =
        |f: fn(&ExpiryVol) -> Option<f64>| -> Option<f64> { Some(f(a)? + (f(b)? - f(a)?) * wgt) };
    let rr25 = lin(|x| Some(x.c25? - x.p25?));
    let fly = lin(|x| Some((x.c25? + x.p25?) / 2.0 - x.atm));
    ConstantMaturity {
        atm,
        rr25,
        fly25: fly,
    }
}

/// Annualized close-to-close realized volatility (percent) over `hours` hourly closes ending at
/// `end` (inclusive), zero-mean. Needs 80% of the hourly returns to be present.
pub fn realized_vol(closes: &BTreeMap<i64, f64>, end: i64, hours: i64) -> Option<f64> {
    let start = end - hours * HOUR;
    let mut prev: Option<(i64, f64)> = None;
    let (mut sum, mut n) = (0.0, 0i64);
    for (&ts, &px) in closes.range(start..=end) {
        if !(px > 0.0) {
            prev = None;
            continue;
        }
        if let Some((pts, ppx)) = prev {
            if ts - pts == HOUR {
                let r = (px / ppx).ln();
                sum += r * r;
                n += 1;
            }
        }
        prev = Some((ts, px));
    }
    (n as f64 >= 0.8 * hours as f64 && n > 0)
        .then(|| (sum / n as f64 * HOURS_PER_YEAR).sqrt() * 100.0)
}

/// Share of `history` at or below `value`, in percent.
pub fn percentile_rank(history: &[f64], value: f64) -> Option<f64> {
    if history.is_empty() || !value.is_finite() {
        return None;
    }
    let below = history.iter().filter(|v| **v <= value).count();
    Some(below as f64 / history.len() as f64 * 100.0)
}

pub fn history_status(days: usize) -> &'static str {
    if days >= FULL_DAYS {
        "ok"
    } else if days >= MIN_DAYS {
        "provisional"
    } else {
        "insufficient_history"
    }
}

/// One day of the regime series (values at the last hour of the UTC day).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Daily {
    pub day: i64,
    pub iv30: Option<f64>,
    pub rv30: Option<f64>,
    pub rr25_30d: Option<f64>,
    pub slope_7_30: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BaseRate {
    pub days: usize,
    pub share_iv_above: f64,
    pub mean_spread: f64,
    pub bucket: Option<(f64, f64, usize, f64, f64)>,
}

/// How often 30-day implied volatility exceeded the realized volatility of the next 30 days.
/// Overall, and among days whose implied-vol percentile (trailing year, earlier days only) was in
/// the same quintile as `current_pct`. Windows overlap, so independent samples are days / 30.
pub fn base_rate(daily: &[Daily], current_pct: Option<f64>) -> Option<BaseRate> {
    let by_day: HashMap<i64, &Daily> = daily.iter().map(|d| (d.day, d)).collect();
    let mut trailing: Vec<f64> = Vec::new();
    let mut all: Vec<f64> = Vec::new();
    let mut bucketed: Vec<f64> = Vec::new();
    let bucket = current_pct.map(|p| ((p / 20.0).floor() as i64).clamp(0, 4));
    for d in daily {
        let Some(iv) = d.iv30 else { continue };
        let pct = (trailing.len() >= FULL_DAYS)
            .then(|| percentile_rank(&trailing[trailing.len() - FULL_DAYS..], iv))
            .flatten();
        trailing.push(iv);
        let Some(future) = by_day.get(&(d.day + 30 * DAY)).and_then(|f| f.rv30) else {
            continue;
        };
        let spread = iv - future;
        all.push(spread);
        if let (Some(b), Some(p)) = (bucket, pct) {
            if ((p / 20.0).floor() as i64).clamp(0, 4) == b {
                bucketed.push(spread);
            }
        }
    }
    if all.len() < FULL_DAYS {
        return None;
    }
    let stats = |v: &[f64]| {
        (
            v.iter().filter(|s| **s > 0.0).count() as f64 / v.len() as f64 * 100.0,
            v.iter().sum::<f64>() / v.len() as f64,
        )
    };
    let (share, mean) = stats(&all);
    Some(BaseRate {
        days: all.len(),
        share_iv_above: share,
        mean_spread: mean,
        bucket: bucket.filter(|_| bucketed.len() >= 30).map(|b| {
            let (s, m) = stats(&bucketed);
            (
                b as f64 * 20.0,
                b as f64 * 20.0 + 20.0,
                bucketed.len(),
                s,
                m,
            )
        }),
    })
}

pub fn vol_price_label(pct: Option<f64>, vrp: Option<f64>) -> (Option<&'static str>, &'static str) {
    match (pct, vrp) {
        (Some(p), _) => (
            Some(if p >= 80.0 {
                "expensive"
            } else if p <= 20.0 {
                "cheap"
            } else {
                "normal"
            }),
            "percentile",
        ),
        (None, Some(v)) => (
            Some(if v >= 5.0 {
                "expensive"
            } else if v <= -5.0 {
                "cheap"
            } else {
                "normal"
            }),
            "vrp",
        ),
        _ => (None, "none"),
    }
}

pub fn fear_label(rr25: Option<f64>) -> Option<&'static str> {
    rr25.map(|v| {
        if v <= -2.0 {
            "puts"
        } else if v >= 2.0 {
            "calls"
        } else {
            "neutral"
        }
    })
}

pub fn term_label(slope_7_30: Option<f64>) -> Option<&'static str> {
    slope_7_30.map(|v| {
        if v >= 1.0 {
            "contango"
        } else if v <= -1.0 {
            "backwardation"
        } else {
            "flat"
        }
    })
}

// ---------------------------------------------------------------------------------------------
// Rows and snapshot
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HourRow {
    pub dvol: Option<f64>,
    pub perp_close: Option<f64>,
    pub fwd_30d: Option<f64>,
    pub atm_7d: Option<f64>,
    pub atm_30d: Option<f64>,
    pub atm_90d: Option<f64>,
    pub rr25_7d: Option<f64>,
    pub rr25_30d: Option<f64>,
    pub fly25_30d: Option<f64>,
    pub expiries: Option<i16>,
}

impl HourRow {
    fn iv30(&self) -> Option<f64> {
        self.dvol.or(self.atm_30d)
    }
    fn slope_7_30(&self) -> Option<f64> {
        Some(self.atm_30d? - self.atm_7d?)
    }
}

fn r2(v: Option<f64>) -> Value {
    v.filter(|x| x.is_finite())
        .map(|x| json!((x * 100.0).round() / 100.0))
        .unwrap_or(Value::Null)
}

fn iso(secs: i64) -> String {
    DateTime::<Utc>::from_timestamp(secs, 0)
        .unwrap_or_default()
        .to_rfc3339()
}

/// Daily series from hourly rows: the last row of each UTC day; realized vol at the day's end.
pub fn daily_series(rows: &BTreeMap<i64, HourRow>, uses_dvol: bool) -> Vec<Daily> {
    let closes: BTreeMap<i64, f64> = rows
        .iter()
        .filter_map(|(t, r)| r.perp_close.map(|p| (*t, p)))
        .collect();
    let mut last: BTreeMap<i64, (i64, HourRow)> = BTreeMap::new();
    for (t, r) in rows {
        last.insert(t.div_euclid(DAY) * DAY, (*t, *r));
    }
    last.into_iter()
        .map(|(day, (t, r))| Daily {
            day,
            iv30: if uses_dvol { r.dvol } else { r.atm_30d },
            rv30: realized_vol(&closes, t, 30 * 24),
            rr25_30d: r.rr25_30d,
            slope_7_30: r.slope_7_30(),
        })
        .collect()
}

fn ranked(values: &[f64], current: Option<f64>) -> Value {
    let hist = &values[values.len().saturating_sub(FULL_DAYS)..];
    let status = history_status(hist.len());
    let pct = if status == "insufficient_history" {
        None
    } else {
        current.and_then(|v| percentile_rank(hist, v))
    };
    json!({"value": r2(current), "percentile": r2(pct), "days": hist.len(), "status": status})
}

pub fn build_snapshot(underlying: &str, rows: &BTreeMap<i64, HourRow>, now: i64) -> Value {
    let uses_dvol = rows.values().any(|r| r.dvol.is_some());
    let closes: BTreeMap<i64, f64> = rows
        .iter()
        .filter_map(|(t, r)| r.perp_close.map(|p| (*t, p)))
        .collect();
    let last_with = |f: fn(&HourRow) -> bool| rows.iter().rev().find(|(_, r)| f(r));
    let chain = last_with(|r| r.atm_30d.is_some() || r.atm_7d.is_some())
        .filter(|(t, _)| now - **t <= 3 * HOUR);
    let dvol = last_with(|r| r.dvol.is_some()).filter(|(t, _)| now - **t <= 3 * HOUR);
    let perp_end = closes.keys().next_back().copied();
    let c = chain.map(|(_, r)| *r).unwrap_or_default();
    let iv30 = if uses_dvol {
        dvol.and_then(|(_, r)| r.dvol)
    } else {
        c.atm_30d
    };
    let rv30 = perp_end.and_then(|e| realized_vol(&closes, e, 30 * 24));
    let rv7 = perp_end.and_then(|e| realized_vol(&closes, e, 7 * 24));
    let vrp = match (iv30, rv30) {
        (Some(i), Some(r)) => Some(i - r),
        _ => None,
    };
    let daily = daily_series(rows, uses_dvol);
    // Completed days only for ranking; the current value is ranked against them.
    let today = now.div_euclid(DAY) * DAY;
    let past: Vec<&Daily> = daily.iter().filter(|d| d.day < today).collect();
    let col =
        |f: fn(&Daily) -> Option<f64>| -> Vec<f64> { past.iter().filter_map(|d| f(d)).collect() };
    let iv_hist = col(|d| d.iv30);
    let vrp_hist = col(|d| Some(d.iv30? - d.rv30?));
    let rr_hist = col(|d| d.rr25_30d);
    let slope_hist = col(|d| d.slope_7_30);
    let iv_rank = ranked(&iv_hist, iv30);
    let iv_pct = iv_rank["percentile"].as_f64();
    let (vol_label, vol_basis) = vol_price_label(iv_pct, vrp);
    let slope_7_30 = c.slope_7_30();
    let slope_30_90 = match (c.atm_90d, c.atm_30d) {
        (Some(a), Some(b)) => Some(a - b),
        _ => None,
    };
    let base = base_rate(
        &daily
            .iter()
            .filter(|d| d.day < today)
            .copied()
            .collect::<Vec<_>>(),
        iv_pct,
    )
    .map(|b| {
        json!({
            "days": b.days,
            "independent_windows": b.days / 30,
            "share_iv_above_future_rv": r2(Some(b.share_iv_above)),
            "mean_iv_minus_future_rv": r2(Some(b.mean_spread)),
            "bucket": b.bucket.map(|(lo, hi, n, s, m)| json!({
                "percentile_from": lo, "percentile_to": hi, "days": n,
                "independent_windows": n / 30,
                "share_iv_above_future_rv": r2(Some(s)), "mean_iv_minus_future_rv": r2(Some(m)),
            })),
        })
    });
    let since = now - 400 * DAY;
    let daily_out: Vec<Value> = daily
        .iter()
        .filter(|d| d.day >= since)
        .map(|d| {
            let vrp = match (d.iv30, d.rv30) {
                (Some(i), Some(r)) => Some(i - r),
                _ => None,
            };
            json!([
                d.day,
                r2(d.iv30),
                r2(d.rv30),
                r2(vrp),
                r2(d.rr25_30d),
                r2(d.slope_7_30)
            ])
        })
        .collect();
    let hourly_out: Vec<Value> = rows
        .range(now - 30 * DAY..)
        .filter(|(_, r)| r.atm_30d.is_some() || r.atm_7d.is_some() || r.dvol.is_some())
        .map(|(t, r)| {
            json!([
                t,
                r2(r.iv30()),
                r2(r.atm_7d),
                r2(r.atm_30d),
                r2(r.atm_90d),
                r2(r.rr25_30d),
                r2(r.fly25_30d)
            ])
        })
        .collect();
    let chain_days = rows
        .iter()
        .find(|(_, r)| r.atm_30d.is_some())
        .map(|(t, _)| (now - t) as f64 / DAY as f64);
    json!({
        "underlying": underlying,
        "as_of": iso(now),
        "method_version": METHOD_VERSION,
        "sources": {
            "iv30": if uses_dvol { "deribit_dvol" } else { "input_chain_atm_30d" },
            "realized": "deribit_perpetual_hourly_close",
            "chain": "input_options_chain",
            "chain_history_days": r2(chain_days),
        },
        "current": {
            "iv30": r2(iv30),
            "dvol": r2(dvol.and_then(|(_, r)| r.dvol)),
            "dvol_hour": dvol.map(|(t, _)| iso(*t)),
            "chain_hour": chain.map(|(t, _)| iso(*t)),
            "atm_7d": r2(c.atm_7d), "atm_30d": r2(c.atm_30d), "atm_90d": r2(c.atm_90d),
            "rr25_7d": r2(c.rr25_7d), "rr25_30d": r2(c.rr25_30d), "fly25_30d": r2(c.fly25_30d),
            "slope_7_30": r2(slope_7_30), "slope_30_90": r2(slope_30_90),
            "fwd_30d": r2(c.fwd_30d),
            "rv7": r2(rv7), "rv30": r2(rv30), "vrp": r2(vrp),
            "perp_hour": perp_end.map(iso),
        },
        "ranks": {
            "iv30": iv_rank,
            "vrp": ranked(&vrp_hist, vrp),
            "rr25_30d": ranked(&rr_hist, c.rr25_30d),
            "slope_7_30": ranked(&slope_hist, slope_7_30),
        },
        "answers": {
            "vol_price": vol_label, "vol_price_basis": vol_basis,
            "fear": fear_label(c.rr25_30d),
            "term": term_label(slope_7_30),
        },
        "base_rate": base,
        "history": {
            "daily_columns": ["day", "iv30", "rv30", "vrp", "rr25_30d", "slope_7_30"],
            "daily": daily_out,
            "hourly_columns": ["ts", "iv30", "atm_7d", "atm_30d", "atm_90d", "rr25_30d", "fly25_30d"],
            "hourly": hourly_out,
        },
        "thresholds": {
            "percentile_min_days": MIN_DAYS, "percentile_full_days": FULL_DAYS,
            "expensive_percentile": 80, "cheap_percentile": 20, "vrp_points": 5,
            "fear_rr_points": 2, "term_slope_points": 1,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_labels() {
        assert_eq!(parse_expiry("27NOV26"), Some(1_795_766_400));
        assert_eq!(parse_expiry("7NOV26"), Some(1_794_038_400));
        assert_eq!(parse_expiry("BAD"), None);
        assert_eq!(parse_expiry("32NOV26"), None);
    }

    fn flat(iv: f64, fwd: f64) -> Vec<Quote> {
        let mut v = Vec::new();
        for k in [80.0, 90.0, 100.0, 110.0, 120.0] {
            let d = (fwd - k) / 80.0;
            v.push(Quote {
                strike: k,
                call: true,
                iv,
                delta: (0.5 + d).clamp(0.01, 0.99),
            });
            v.push(Quote {
                strike: k,
                call: false,
                iv: iv + 2.0,
                delta: (-0.5 + d).clamp(-0.99, -0.01),
            });
        }
        v
    }

    #[test]
    fn atm_uses_otm_side_and_log_interpolation() {
        let e = expiry_vol(&flat(50.0, 100.0), 100.0, 0.1).unwrap();
        // At the forward the call is the OTM side (strike >= fwd).
        assert!((e.atm - 50.0).abs() < 1e-9);
        let e = expiry_vol(&flat(50.0, 95.0), 95.0, 0.1).unwrap();
        // Between the 90 put (52) and the 100 call (50).
        assert!(e.atm > 50.0 && e.atm < 52.0);
        assert!(expiry_vol(&flat(50.0, 130.0), 130.0, 0.1).is_none());
    }

    #[test]
    fn delta_interpolation_gives_risk_reversal() {
        let e = expiry_vol(&flat(50.0, 100.0), 100.0, 0.1).unwrap();
        assert!((e.c25.unwrap() - 50.0).abs() < 1e-9);
        assert!((e.p25.unwrap() - 52.0).abs() < 1e-9);
    }

    #[test]
    fn total_variance_interpolation() {
        let a = ExpiryVol {
            t: 7.0 / 365.0,
            fwd: 1.0,
            atm: 40.0,
            c25: Some(40.0),
            p25: Some(44.0),
        };
        let b = ExpiryVol {
            t: 60.0 / 365.0,
            fwd: 1.0,
            atm: 60.0,
            c25: Some(58.0),
            p25: Some(66.0),
        };
        let m = constant_maturity(&[a, b], 30.0);
        let w: f64 =
            0.16 * 7.0 / 365.0 + (0.36 * 60.0 / 365.0 - 0.16 * 7.0 / 365.0) * (23.0 / 53.0);
        assert!((m.atm.unwrap() - (w / (30.0 / 365.0)).sqrt() * 100.0).abs() < 1e-9);
        assert!((m.rr25.unwrap() - (-4.0 + (-8.0 + 4.0) * 23.0 / 53.0)).abs() < 1e-9);
        // No extrapolation past the last expiry; expiries under 2 days are ignored.
        assert_eq!(
            constant_maturity(&[a, b], 90.0),
            ConstantMaturity::default()
        );
        let tiny = ExpiryVol {
            t: 1.0 / 365.0,
            ..a
        };
        assert_eq!(
            constant_maturity(&[tiny, b], 7.0),
            ConstantMaturity::default()
        );
    }

    #[test]
    fn realized_vol_needs_coverage() {
        let mut c = BTreeMap::new();
        let mut px = 100.0;
        for i in 0..=48 {
            c.insert(i * HOUR, px);
            px *= if i % 2 == 0 { 1.01 } else { 1.0 / 1.01 };
        }
        let rv = realized_vol(&c, 48 * HOUR, 48).unwrap();
        let expect = (1.01f64.ln().powi(2) * HOURS_PER_YEAR).sqrt() * 100.0;
        assert!((rv - expect).abs() < 1e-6);
        for i in 10..30 {
            c.remove(&(i * HOUR));
        }
        assert!(realized_vol(&c, 48 * HOUR, 48).is_none());
    }

    #[test]
    fn percentile_and_status() {
        assert_eq!(percentile_rank(&[1.0, 2.0, 3.0, 4.0], 2.0), Some(50.0));
        assert_eq!(history_status(10), "insufficient_history");
        assert_eq!(history_status(45), "provisional");
        assert_eq!(history_status(400), "ok");
    }

    #[test]
    fn labels() {
        assert_eq!(
            vol_price_label(Some(85.0), Some(-10.0)),
            (Some("expensive"), "percentile")
        );
        assert_eq!(vol_price_label(None, Some(-6.0)), (Some("cheap"), "vrp"));
        assert_eq!(vol_price_label(None, None), (None, "none"));
        assert_eq!(fear_label(Some(-3.0)), Some("puts"));
        assert_eq!(term_label(Some(-1.5)), Some("backwardation"));
    }

    #[test]
    fn base_rate_counts_future_realized() {
        let mut daily = Vec::new();
        for i in 0..800i64 {
            daily.push(Daily {
                day: i * DAY,
                iv30: Some(50.0 + (i % 10) as f64),
                rv30: Some(45.0),
                ..Default::default()
            });
        }
        let b = base_rate(&daily, Some(90.0)).unwrap();
        assert_eq!(b.days, 770);
        assert_eq!(b.share_iv_above, 100.0);
        assert!(b.bucket.is_some());
        assert!(base_rate(&daily[..300], None).is_none());
    }

    #[test]
    fn snapshot_marks_short_history() {
        let mut rows = BTreeMap::new();
        let now = 100 * DAY;
        for h in 0..(10 * 24) {
            let t = now - h * HOUR;
            rows.insert(
                t,
                HourRow {
                    perp_close: Some(100.0 + (h % 3) as f64),
                    atm_7d: Some(40.0),
                    atm_30d: Some(45.0),
                    rr25_30d: Some(-3.0),
                    ..Default::default()
                },
            );
        }
        let s = build_snapshot("SOL", &rows, now);
        assert_eq!(s["sources"]["iv30"], "input_chain_atm_30d");
        assert_eq!(s["ranks"]["iv30"]["status"], "insufficient_history");
        assert!(s["ranks"]["iv30"]["percentile"].is_null());
        assert_eq!(s["answers"]["fear"], "puts");
        assert_eq!(s["answers"]["term"], "contango");
        assert!(s["base_rate"].is_null());
    }
}
