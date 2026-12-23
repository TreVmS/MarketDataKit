//! Funding settlement interval and next settlement time per venue symbol.
//!
//! Priority: the interval the venue reports (collector refresh into
//! `meta.symbols`), then the spacing of observed `next_funding_time` steps,
//! then the spacing of settled rates. Both observed values are returned too,
//! so a disagreement with the venue figure is visible to clients.

use chrono::{DateTime, Duration, TimeZone, Utc};
use serde_json::{json, Value};

/// A venue figure older than this is treated as stale and observations win.
const REPORTED_FRESH_HOURS: i64 = 2;
/// Plausible interval range in minutes; anything else is a gap or a duplicate.
pub const MIN_INTERVAL_MINUTES: i64 = 15;
pub const MAX_INTERVAL_MINUTES: i64 = 1440;

#[derive(Debug, Clone)]
pub struct VenueFunding {
    pub symbol_id: i32,
    pub exchange: String,
    pub native_symbol: String,
    pub interval_minutes: Option<i32>,
    pub interval_source: &'static str,
    pub reported_minutes: Option<i32>,
    pub reported_at: Option<DateTime<Utc>>,
    pub observed_minutes: Option<i32>,
    pub settled_minutes: Option<i32>,
    pub next_funding_time: Option<DateTime<Utc>>,
    pub next_funding_source: &'static str,
}

#[allow(clippy::too_many_arguments)]
pub fn resolve(
    symbol_id: i32,
    exchange: String,
    native_symbol: String,
    reported: Option<i32>,
    reported_at: Option<DateTime<Utc>>,
    observed: Option<i32>,
    settled: Option<i32>,
    latest_next: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> VenueFunding {
    let fresh = reported_at.is_some_and(|t| now - t <= Duration::hours(REPORTED_FRESH_HOURS));
    let (interval_minutes, interval_source) = match (reported, fresh) {
        (Some(m), true) => (Some(m), "venue"),
        _ => match (observed, settled, reported) {
            (Some(m), _, _) => (Some(m), "next_funding_time"),
            (None, Some(m), _) => (Some(m), "settlements"),
            (None, None, Some(m)) => (Some(m), "venue_stale"),
            // Hyperliquid perpetuals settle hourly and publish no next time.
            (None, None, None) if exchange.eq_ignore_ascii_case("hyperliquid") => {
                (Some(60), "venue_rule")
            }
            _ => (None, "unknown"),
        },
    };
    let (next_funding_time, next_funding_source) = match latest_next {
        Some(t) if t > now => (Some(t), "venue"),
        _ => match interval_minutes {
            Some(m) => (Some(next_on_grid(now, m)), "projected"),
            None => (None, "unknown"),
        },
    };
    VenueFunding {
        symbol_id,
        exchange,
        native_symbol,
        interval_minutes,
        interval_source,
        reported_minutes: reported,
        reported_at,
        observed_minutes: observed,
        settled_minutes: settled,
        next_funding_time,
        next_funding_source,
    }
}

/// Next settlement after `now` on the UTC grid of `minutes` (00:00, 04:00, …).
pub fn next_on_grid(now: DateTime<Utc>, minutes: i32) -> DateTime<Utc> {
    let step = i64::from(minutes.max(1)) * 60_000;
    let ms = (now.timestamp_millis().div_euclid(step) + 1) * step;
    Utc.timestamp_millis_opt(ms).single().unwrap_or(now)
}

pub fn hours(minutes: Option<i32>) -> Option<f64> {
    minutes.map(|m| f64::from(m) / 60.0)
}

/// The interval every venue shares, or `None` when they differ or none is known.
pub fn common_minutes(venues: &[VenueFunding]) -> Option<i32> {
    let mut known = venues.iter().filter_map(|v| v.interval_minutes);
    let first = known.next()?;
    known.all(|m| m == first).then_some(first)
}

fn ms(t: Option<DateTime<Utc>>) -> Option<i64> {
    t.map(|t| t.timestamp_millis())
}

pub fn venue_json(v: &VenueFunding) -> Value {
    let agrees = match (v.reported_minutes, v.observed_minutes.or(v.settled_minutes)) {
        (Some(a), Some(b)) => Some(a == b),
        _ => None,
    };
    json!({
        "exchange": v.exchange,
        "native_symbol": v.native_symbol,
        "interval_hours": hours(v.interval_minutes),
        "interval_minutes": v.interval_minutes,
        "interval_source": v.interval_source,
        "reported_interval_hours": hours(v.reported_minutes),
        "reported_at": ms(v.reported_at),
        "observed_interval_hours": hours(v.observed_minutes),
        "settled_interval_hours": hours(v.settled_minutes),
        "interval_agrees": agrees,
        "next_funding_time": ms(v.next_funding_time),
        "next_funding_source": v.next_funding_source,
        "settlements_per_year": v.interval_minutes.map(|m| 525_600.0 / f64::from(m)),
    })
}

/// Summary block for funding responses: shared interval (if any), earliest
/// next settlement, and every venue's own schedule.
pub fn summary_json(venues: &[VenueFunding]) -> Value {
    let common = common_minutes(venues);
    let next = venues.iter().filter_map(|v| v.next_funding_time).min();
    let mixed = common.is_none() && venues.iter().any(|v| v.interval_minutes.is_some());
    json!({
        "interval_hours": hours(common),
        "interval_minutes": common,
        "next_funding_time": ms(next),
        "rate_unit": "fraction per settlement interval",
        "note": if mixed { json!("venues settle on different intervals; pass exchange= for one venue's series, or annualise per venue") } else { Value::Null },
        "venues": venues.iter().map(venue_json).collect::<Vec<_>>(),
    })
}

/// Per-row interval for one venue series ordered by time: the step between the
/// row's next_funding_time and the previous distinct one; rows before the first
/// observed step take `fallback`.
pub fn row_intervals(next_times: &[Option<i64>], fallback: Option<i32>) -> Vec<Option<i32>> {
    let mut out = Vec::with_capacity(next_times.len());
    let mut prev: Option<i64> = None;
    let mut current: Option<i32> = None;
    for t in next_times {
        if let Some(t) = *t {
            if let Some(p) = prev {
                let minutes = ((t - p) as f64 / 60_000.0).round() as i64;
                if (MIN_INTERVAL_MINUTES..=MAX_INTERVAL_MINUTES).contains(&minutes) {
                    current = Some(minutes as i32);
                }
            }
            if prev.is_none_or(|p| (t - p).abs() >= MIN_INTERVAL_MINUTES * 60_000) {
                prev = Some(t);
            }
        }
        out.push(current.or(fallback));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(h: i64) -> DateTime<Utc> {
        Utc.timestamp_millis_opt(1_760_000_000_000 - 1_760_000_000_000 % 86_400_000 + h * 3_600_000)
            .single()
            .unwrap()
    }

    #[test]
    fn fresh_venue_figure_wins_and_stale_one_yields_to_observations() {
        let now = at(10);
        let v = resolve(
            1,
            "bybit".into(),
            "X".into(),
            Some(240),
            Some(now),
            Some(480),
            None,
            Some(at(12)),
            now,
        );
        assert_eq!(
            (v.interval_minutes, v.interval_source),
            (Some(240), "venue")
        );
        assert_eq!(v.next_funding_time, Some(at(12)));
        let v = resolve(
            1,
            "bybit".into(),
            "X".into(),
            Some(240),
            Some(at(0)),
            Some(480),
            None,
            None,
            now,
        );
        assert_eq!(
            (v.interval_minutes, v.interval_source),
            (Some(480), "next_funding_time")
        );
        assert_eq!(
            (v.next_funding_time, v.next_funding_source),
            (Some(at(16)), "projected")
        );
        let v = resolve(
            1,
            "hyperliquid".into(),
            "BTC".into(),
            None,
            None,
            None,
            None,
            None,
            now,
        );
        assert_eq!(
            (v.interval_minutes, v.interval_source),
            (Some(60), "venue_rule")
        );
        assert_eq!(v.next_funding_time, Some(at(11)));
        let v = resolve(
            1,
            "gate".into(),
            "X".into(),
            None,
            None,
            None,
            Some(480),
            None,
            now,
        );
        assert_eq!(v.interval_source, "settlements");
    }

    #[test]
    fn grid_projection_is_strictly_after_now() {
        assert_eq!(next_on_grid(at(8), 480), at(16));
        assert_eq!(next_on_grid(at(8) + Duration::minutes(1), 240), at(12));
    }

    #[test]
    fn row_intervals_follow_next_time_steps() {
        let h = |x: i64| Some(at(x).timestamp_millis());
        // 8h schedule, then the venue switches to 4h after the 16:00 settlement.
        let series = [h(8), h(8), h(16), h(16), h(20), h(20)];
        assert_eq!(
            row_intervals(&series, Some(240)),
            vec![
                Some(240),
                Some(240),
                Some(480),
                Some(480),
                Some(240),
                Some(240)
            ]
        );
        // Millisecond jitter inside one period is not a step.
        let jitter = [h(8), Some(at(8).timestamp_millis() + 3), h(16)];
        assert_eq!(row_intervals(&jitter, None), vec![None, None, Some(480)]);
    }

    #[test]
    fn mixed_venues_have_no_common_interval() {
        let now = at(1);
        let a = resolve(
            1,
            "binance".into(),
            "X".into(),
            Some(480),
            Some(now),
            None,
            None,
            None,
            now,
        );
        let b = resolve(
            2,
            "bybit".into(),
            "X".into(),
            Some(240),
            Some(now),
            None,
            None,
            None,
            now,
        );
        assert_eq!(common_minutes(&[a.clone(), a.clone()]), Some(480));
        assert_eq!(common_minutes(&[a, b]), None);
    }
}
