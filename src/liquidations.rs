//! Liquidation feeds are not full records on every venue. Binance and OKX
//! publish at most one forced order per symbol per second; Bybit publishes
//! every liquidation but reports the position side instead of the order side.
//! This module keeps those venue facts in one place and estimates coverage
//! from how many seconds of each minute carried a print.

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

/// Minute share of occupied seconds above which the Poisson correction is a floor.
const SATURATED_SHARE: f64 = 0.9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawSide {
    /// `side` is the forced order: `sell` closes a long.
    Order,
    /// `side` is the liquidated position: `buy` is a long.
    Position,
}

#[derive(Debug, Clone, Copy)]
pub struct VenueFeed {
    pub channel: &'static str,
    /// Published per-symbol cap; `None` means the venue documents every liquidation.
    pub cap_per_symbol_per_second: Option<u32>,
    pub raw_side: RawSide,
    pub price: &'static str,
    pub source: &'static str,
}

pub fn venue_feed(exchange: &str) -> Option<VenueFeed> {
    match exchange.to_ascii_lowercase().as_str() {
        "binance" => Some(VenueFeed {
            channel: "<symbol>@forceOrder",
            cap_per_symbol_per_second: Some(1),
            raw_side: RawSide::Order,
            price: "average fill price of the forced order",
            source: "Binance USDⓈ-M: only the latest liquidation order within 1000ms is pushed",
        }),
        "okx" => Some(VenueFeed {
            channel: "liquidation-orders (SWAP)",
            cap_per_symbol_per_second: Some(1),
            raw_side: RawSide::Order,
            price: "bankruptcy price, not an execution",
            source: "OKX v5: at most one order per contract per second; not the total liquidations",
        }),
        "bybit" => Some(VenueFeed {
            channel: "allLiquidation.<symbol>",
            cap_per_symbol_per_second: None,
            raw_side: RawSide::Position,
            price: "execution price",
            source: "Bybit v5: all liquidations, pushed every 500ms; side is the position side",
        }),
        _ => None,
    }
}

/// `long`, `short` or `unknown` for a stored `bronze.liq_events.side`.
pub fn position_side(exchange: &str, raw_side: &str) -> &'static str {
    let buy = match raw_side.to_ascii_lowercase().as_str() {
        "buy" => true,
        "sell" => false,
        _ => return "unknown",
    };
    match venue_feed(exchange).map(|f| f.raw_side) {
        Some(RawSide::Order) => {
            if buy {
                "short"
            } else {
                "long"
            }
        }
        Some(RawSide::Position) => {
            if buy {
                "long"
            } else {
                "short"
            }
        }
        None => "unknown",
    }
}

/// Prints of one symbol inside one UTC minute.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MinuteCell {
    pub occupied_seconds: i64,
    pub events: i64,
    pub multi_event_seconds: i64,
    pub notional: f64,
}

/// Version of `BYBIT_PER_OCCUPIED_SECOND`. Bump it with every recalibration: market stress
/// (gold.liq_stress_5m) then refolds its whole history with the new factors.
pub const CALIBRATION_VERSION: i16 = 1;

/// Bybit liquidations per occupied second, by occupied seconds in the minute.
/// Measured on all Bybit linear symbols 2026-10-05..19 (docs/LIQUIDATION_COVERAGE.md).
/// Bybit is uncapped, so this is how often one visible second hides several.
const BYBIT_PER_OCCUPIED_SECOND: [(i64, f64); 5] = [
    (1, 1.0652),
    (4, 1.3133),
    (9, 1.9716),
    (29, 3.5632),
    (60, 9.5621),
];

/// Expected true events in a capped minute, scaled by Bybit's clustering at the same activity.
/// Bybit's books are smaller than Binance's, so the true count is likely higher still.
pub fn calibrated_events(cell: &MinuteCell, capped: bool) -> f64 {
    let observed = cell.events.max(0) as f64;
    if !capped || cell.occupied_seconds <= 0 {
        return observed;
    }
    let k = cell.occupied_seconds.min(60);
    let per_second = BYBIT_PER_OCCUPIED_SECOND
        .iter()
        .find(|(upto, _)| k <= *upto)
        .map_or(1.0, |(_, m)| *m);
    (k as f64 * per_second).max(observed)
}

/// Poisson count for a capped minute and whether the correction saturated.
///
/// With a per-second cap a second shows a print when at least one liquidation
/// happened. Under a constant Poisson rate inside the minute the share `p` of
/// occupied seconds gives `λ = -ln(1 - p)` per second. Bursts inside a minute
/// make the true count larger still, so coverage from this is an upper bound.
pub fn poisson_events(cell: &MinuteCell, capped: bool) -> (f64, bool) {
    let observed = cell.events.max(0) as f64;
    if !capped {
        return (observed, false);
    }
    let share = (cell.occupied_seconds.clamp(0, 60) as f64) / 60.0;
    let saturated = share >= SATURATED_SHARE;
    let share = share.min(59.5 / 60.0);
    let corrected = -60.0 * (1.0 - share).ln();
    (corrected.max(observed), saturated)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
    pub observed_events: i64,
    pub estimated_events: f64,
    pub poisson_events: f64,
    pub observed_notional: f64,
    pub estimated_notional: f64,
    pub active_minutes: i64,
    pub saturated_minutes: i64,
    pub multi_event_seconds: i64,
}

/// Scale factor from observed to estimated for one minute cell: estimated events / observed events.
/// The pushed print is the latest order, not the largest, so mean size carries over and notional
/// (total or per side) is scaled by the same factor. Market stress uses this too, so its totals
/// equal /realtime/liquidations/coverage.
pub fn scale(cell: &MinuteCell, capped: bool) -> f64 {
    if cell.events > 0 {
        calibrated_events(cell, capped) / cell.events as f64
    } else {
        0.0
    }
}

pub fn is_capped(exchange: &str) -> bool {
    venue_feed(exchange).is_some_and(|f| f.cap_per_symbol_per_second.is_some())
}

impl Summary {
    fn add(&mut self, cell: &MinuteCell, capped: bool) {
        let estimated = calibrated_events(cell, capped);
        let (poisson, saturated) = poisson_events(cell, capped);
        self.observed_events += cell.events;
        self.estimated_events += estimated;
        self.poisson_events += poisson;
        self.observed_notional += cell.notional;
        self.estimated_notional += cell.notional * scale(cell, capped);
        self.active_minutes += 1;
        self.saturated_minutes += i64::from(saturated);
        self.multi_event_seconds += cell.multi_event_seconds;
    }

    pub fn coverage(&self) -> Option<f64> {
        (self.estimated_events > 0.0).then(|| self.observed_events as f64 / self.estimated_events)
    }

    pub fn poisson_coverage(&self) -> Option<f64> {
        (self.poisson_events > 0.0).then(|| self.observed_events as f64 / self.poisson_events)
    }
}

/// Coverage per exchange and, optionally, per bucket start.
#[derive(Debug, Default)]
pub struct Coverage {
    pub venues: BTreeMap<String, Summary>,
    pub buckets: BTreeMap<(i64, String), Summary>,
    bucket_secs: Option<i64>,
}

impl Coverage {
    pub fn new(bucket_secs: Option<i64>) -> Self {
        Self {
            bucket_secs: bucket_secs.filter(|s| *s >= 60),
            ..Self::default()
        }
    }

    pub fn add_minute(&mut self, exchange: &str, minute_start: i64, cell: &MinuteCell) {
        let capped = is_capped(exchange);
        let exchange = exchange.to_ascii_lowercase();
        if let Some(step) = self.bucket_secs {
            self.buckets
                .entry((minute_start.div_euclid(step) * step, exchange.clone()))
                .or_default()
                .add(cell, capped);
        }
        self.venues.entry(exchange).or_default().add(cell, capped);
    }

    /// Fold individual prints `(exchange, symbol_id, ts, notional)` into minute cells.
    pub fn from_prints<'a>(
        prints: impl IntoIterator<Item = (&'a str, i32, DateTime<Utc>, f64)>,
        bucket_secs: Option<i64>,
    ) -> Self {
        let mut seconds: HashMap<(&'a str, i32, i64), (i64, f64)> = HashMap::new();
        for (exchange, symbol_id, ts, notional) in prints {
            let slot = seconds
                .entry((exchange, symbol_id, ts.timestamp()))
                .or_default();
            slot.0 += 1;
            slot.1 += notional;
        }
        let mut minutes: BTreeMap<(&'a str, i32, i64), MinuteCell> = BTreeMap::new();
        for ((exchange, symbol_id, second), (events, notional)) in seconds {
            let cell = minutes
                .entry((exchange, symbol_id, second.div_euclid(60) * 60))
                .or_default();
            cell.occupied_seconds += 1;
            cell.events += events;
            cell.multi_event_seconds += i64::from(events > 1);
            cell.notional += notional;
        }
        let mut out = Self::new(bucket_secs);
        for ((exchange, _, minute), cell) in &minutes {
            out.add_minute(exchange, *minute, cell);
        }
        out
    }

    /// `sampling` block keyed by exchange; venues without prints still show their policy.
    pub fn sampling(&self, exchanges: &[String]) -> Value {
        let mut out = serde_json::Map::new();
        let mut names: Vec<String> = exchanges.iter().map(|e| e.to_ascii_lowercase()).collect();
        names.extend(self.venues.keys().cloned());
        names.sort();
        names.dedup();
        for exchange in names {
            let summary = self.venues.get(&exchange).cloned().unwrap_or_default();
            out.insert(exchange.clone(), venue_sampling(&exchange, &summary));
        }
        Value::Object(out)
    }

    pub fn bucket_rows(&self) -> Vec<Value> {
        self.buckets
            .iter()
            .map(|((start, exchange), s)| {
                json!({
                    "ts": DateTime::<Utc>::from_timestamp(*start, 0),
                    "exchange": exchange,
                    "observed_events": s.observed_events,
                    "estimated_events": round(s.estimated_events, 2),
                    "coverage": s.coverage().map(|c| round(c, 4)),
                    "observed_notional": round(s.observed_notional, 2),
                    "estimated_notional": round(s.estimated_notional, 2),
                    "saturated_minutes": s.saturated_minutes,
                })
            })
            .collect()
    }
}

pub fn venue_sampling(exchange: &str, s: &Summary) -> Value {
    let Some(feed) = venue_feed(exchange) else {
        return json!({
            "method": "unsupported",
            "coverage": null,
            "position_side": "unknown",
            "note": "no liquidation feed is collected for this venue",
        });
    };
    let capped = feed.cap_per_symbol_per_second.is_some();
    json!({
        "method": if capped { "sampled_per_symbol_second" } else { "full_feed" },
        "channel": feed.channel,
        "cap_per_symbol_per_second": feed.cap_per_symbol_per_second,
        "raw_side": match feed.raw_side { RawSide::Order => "order_side", RawSide::Position => "position_side" },
        "price": feed.price,
        "source": feed.source,
        "observed_events": s.observed_events,
        "estimated_events": round(s.estimated_events, 2),
        "coverage": if capped { s.coverage().map(|c| round(c, 4)) } else { Some(1.0) },
        "coverage_kind": if capped { "bybit_calibrated_estimate" } else { "venue_documented_complete" },
        "coverage_upper_bound": if capped { s.poisson_coverage().map(|c| round(c, 4)) } else { Some(1.0) },
        "observed_notional": round(s.observed_notional, 2),
        "estimated_notional": round(s.estimated_notional, 2),
        "active_minutes": s.active_minutes,
        "saturated_minutes": s.saturated_minutes,
        "multi_event_seconds": s.multi_event_seconds,
        "excludes": "collector disconnects are not measured; missing prints are not zero",
    })
}

/// One symbol's prints inside one UTC minute, with the raw `buy` notional so sides can be split.
#[derive(Debug, Clone)]
pub struct MinuteRow {
    pub exchange: String,
    pub symbol_id: i32,
    pub minute: i64,
    pub cell: MinuteCell,
    pub buy_notional: f64,
}

pub const METHOD: &str = "Venues capped at one print per symbol per second hide liquidations inside each printed second. Per symbol and UTC minute, k occupied seconds are scaled by how many liquidations Bybit, which is uncapped, shows per occupied second at the same k (1.07 at k=1 up to 3.56 at k=10-29). coverage = observed / that estimate. coverage_upper_bound uses a Poisson rate per minute, -60·ln(1-k/60), which ignores bursts. Notional is scaled by the same factor. Collector disconnects are not measured.";

fn round(v: f64, digits: i32) -> f64 {
    let p = 10f64.powi(digits);
    (v * p).round() / p
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn venues_report_sides_in_their_own_convention() {
        assert_eq!(position_side("binance", "sell"), "long");
        assert_eq!(position_side("binance", "BUY"), "short");
        assert_eq!(position_side("okx", "sell"), "long");
        assert_eq!(position_side("okx", "buy"), "short");
        assert_eq!(position_side("bybit", "buy"), "long");
        assert_eq!(position_side("bybit", "Sell"), "short");
        assert_eq!(position_side("gate", "buy"), "unknown");
        assert_eq!(position_side("binance", ""), "unknown");
    }

    #[test]
    fn an_uncapped_venue_counts_what_it_saw() {
        let cell = MinuteCell {
            occupied_seconds: 60,
            events: 400,
            multi_event_seconds: 60,
            notional: 1.0,
        };
        assert_eq!(poisson_events(&cell, false), (400.0, false));
    }

    #[test]
    fn sparse_seconds_need_almost_no_correction() {
        let cell = MinuteCell {
            occupied_seconds: 1,
            events: 1,
            multi_event_seconds: 0,
            notional: 1.0,
        };
        let (est, saturated) = poisson_events(&cell, true);
        assert!(!saturated);
        assert!((est - 1.0).abs() < 0.01, "{est}");
    }

    #[test]
    fn half_full_seconds_imply_about_forty_two_events() {
        let cell = MinuteCell {
            occupied_seconds: 30,
            events: 30,
            multi_event_seconds: 0,
            notional: 30.0,
        };
        let (est, saturated) = poisson_events(&cell, true);
        assert!(!saturated);
        assert!((est - 60.0 * std::f64::consts::LN_2).abs() < 1e-9);
    }

    #[test]
    fn a_full_minute_is_a_saturated_floor_not_infinity() {
        let cell = MinuteCell {
            occupied_seconds: 60,
            events: 60,
            multi_event_seconds: 0,
            notional: 60.0,
        };
        let (est, saturated) = poisson_events(&cell, true);
        assert!(saturated);
        assert!(est.is_finite() && est > 280.0, "{est}");
    }

    #[test]
    fn a_simulated_poisson_burst_is_not_overcounted() {
        // λ = 1.5/s for one minute, observed through a one-per-second cap.
        let lambda: f64 = 1.5;
        let occupied = (60.0 * (1.0 - (-lambda).exp())).round() as i64;
        let cell = MinuteCell {
            occupied_seconds: occupied,
            events: occupied,
            multi_event_seconds: 0,
            notional: 0.0,
        };
        let (est, _) = poisson_events(&cell, true);
        assert!((est - 90.0).abs() < 4.0, "{est}");
    }

    #[test]
    fn calibration_follows_bybit_clustering_and_never_drops_below_observed() {
        let cell = |k, n| MinuteCell {
            occupied_seconds: k,
            events: n,
            multi_event_seconds: 0,
            notional: 0.0,
        };
        assert_eq!(calibrated_events(&cell(20, 20), false), 20.0);
        assert!((calibrated_events(&cell(1, 1), true) - 1.0652).abs() < 1e-9);
        assert!((calibrated_events(&cell(20, 20), true) - 20.0 * 3.5632).abs() < 1e-9);
        assert_eq!(calibrated_events(&cell(3, 50), true), 50.0);
        assert_eq!(calibrated_events(&cell(0, 0), true), 0.0);
    }

    #[test]
    fn prints_fold_into_seconds_minutes_and_buckets() {
        let t = |s: i64| Utc.timestamp_opt(1_760_000_100 + s, 0).unwrap();
        let prints = vec![
            ("binance", 1, t(0), 10.0),
            ("binance", 1, t(0), 10.0),
            ("binance", 1, t(1), 10.0),
            ("bybit", 2, t(0), 5.0),
            ("bybit", 2, t(0), 5.0),
        ];
        let cov = Coverage::from_prints(prints, Some(300));
        let b = &cov.venues["binance"];
        assert_eq!(
            (b.observed_events, b.multi_event_seconds, b.active_minutes),
            (3, 1, 1)
        );
        assert!(b.estimated_events >= 3.0);
        let y = &cov.venues["bybit"];
        assert_eq!((y.observed_events, y.estimated_events), (2, 2.0));
        assert_eq!(cov.buckets.len(), 2);
        let s = cov.sampling(&["okx".into()]);
        assert_eq!(s["bybit"]["coverage"], 1.0);
        assert_eq!(s["okx"]["observed_events"], 0);
        assert_eq!(s["binance"]["method"], "sampled_per_symbol_second");
    }
}
