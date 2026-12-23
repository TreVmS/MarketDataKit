//! Metric functions over candle series. Nothing here is written back to storage.

use chrono::{DateTime, Utc};
use serde_json::{json, Value};

#[derive(Clone, Debug)]
pub struct Candle {
    pub ts: DateTime<Utc>,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub turnover: f64,
    /// Aggressor buy quantity for this bar, when gold.cvd has it.
    pub buy_qty: Option<f64>,
    /// Aggressor sell quantity for this bar, when gold.cvd has it.
    pub sell_qty: Option<f64>,
    pub mark_price: Option<f64>,
    pub index_price: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct Point {
    pub ts: DateTime<Utc>,
    pub value: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricKind {
    Rsi,
    Ema,
    Sma,
    Atr,
    Vwap,
    Returns,
    LogReturns,
    Volatility,
    Cvd,
    Hurst,
    Basis,
    Premium,
}

pub fn parse_metric(name: &str) -> Option<MetricKind> {
    match name.trim().to_ascii_lowercase().as_str() {
        "rsi" => Some(MetricKind::Rsi),
        "ema" => Some(MetricKind::Ema),
        "sma" => Some(MetricKind::Sma),
        "atr" => Some(MetricKind::Atr),
        "vwap" => Some(MetricKind::Vwap),
        "returns" => Some(MetricKind::Returns),
        "log_returns" => Some(MetricKind::LogReturns),
        "volatility" | "realized_volatility" => Some(MetricKind::Volatility),
        "cvd" | "trade_imbalance" => Some(MetricKind::Cvd),
        "hurst" | "hurst_exponent" => Some(MetricKind::Hurst),
        "basis" => Some(MetricKind::Basis),
        "premium" => Some(MetricKind::Premium),
        _ => None,
    }
}

/// Relative cost. 1 CU = one basic function over at most 1_000 points.
pub fn weight(kind: MetricKind) -> u32 {
    match kind {
        MetricKind::Rsi
        | MetricKind::Ema
        | MetricKind::Sma
        | MetricKind::Atr
        | MetricKind::Vwap
        | MetricKind::Returns
        | MetricKind::LogReturns
        | MetricKind::Basis
        | MetricKind::Premium => 1,
        MetricKind::Cvd | MetricKind::Volatility => 2,
        MetricKind::Hurst => 5,
    }
}

pub fn compute_units(points: usize, kind: MetricKind) -> i64 {
    let chunks = ((points + 999) / 1_000).max(1) as i64;
    chunks * i64::from(weight(kind))
}

#[derive(Debug)]
pub struct ComputeFailure {
    pub code: &'static str,
    pub metric: String,
    pub detail: Value,
}

pub fn known(name: &str) -> bool {
    parse_metric(name).is_some()
        || name == "entropy"
        || crate::metrics::METRIC_KEYS.iter().any(|key| *key == name)
}

pub fn required_points(name: &str, params: &Value) -> usize {
    let period = param_usize(params, "period").unwrap_or(14).max(1);
    let window = param_usize(params, "window").unwrap_or(period).max(1);
    match parse_metric(name) {
        Some(MetricKind::Rsi) | Some(MetricKind::Atr) => period + 1,
        Some(MetricKind::Ema) | Some(MetricKind::Sma) => period,
        Some(MetricKind::Hurst) => window.max(16),
        Some(MetricKind::Volatility) => period.max(2),
        Some(_) => 2,
        None if name == "entropy" => 8,
        None => crate::metrics::LOOKBACK_BARS as usize,
    }
}

pub fn execute(
    name: &str,
    candles: &[Candle],
    params: &Value,
) -> Result<Vec<Point>, ComputeFailure> {
    if let Some(period) = param_usize(params, "period") {
        if period == 0 || period > 5_000 {
            return Err(ComputeFailure {
                code: "INVALID_METRIC_PARAMETER",
                metric: name.into(),
                detail: json!({ "parameter": "period", "value": period }),
            });
        }
    }
    if !known(name) {
        return Err(ComputeFailure {
            code: "UNKNOWN_METRIC",
            metric: name.into(),
            detail: json!({}),
        });
    }
    let need = required_points(name, params);
    if candles.len() < need {
        return Err(ComputeFailure {
            code: "INSUFFICIENT_DATA",
            metric: name.into(),
            detail: json!({ "required": need, "available": candles.len() }),
        });
    }
    if let Some(kind) = parse_metric(name) {
        return Ok(compute(kind, candles, params));
    }
    if name == "entropy" {
        return Ok(entropy(candles));
    }
    Ok(platinum_series(name, candles))
}

fn param_usize(params: &Value, key: &str) -> Option<usize> {
    params.get(key).and_then(|v| v.as_u64()).map(|n| n as usize)
}

fn entropy(candles: &[Candle]) -> Vec<Point> {
    let closes: Vec<f64> = candles.iter().map(|c| c.close).collect();
    let rets = returns(&closes, true);
    candles
        .iter()
        .enumerate()
        .filter_map(|(i, candle)| {
            if i < 8 {
                return None;
            }
            let window: Vec<f64> = rets[i - 7..=i].iter().copied().flatten().collect();
            if window.is_empty() {
                return None;
            }
            let pos = window.iter().filter(|v| **v > 0.0).count() as f64;
            let neg = window.iter().filter(|v| **v < 0.0).count() as f64;
            let n = window.len() as f64;
            let mut h = 0.0;
            for count in [pos, neg] {
                if count > 0.0 {
                    let p = count / n;
                    h -= p * p.ln();
                }
            }
            Some(Point {
                ts: candle.ts,
                value: h,
            })
        })
        .collect()
}

fn platinum_series(name: &str, candles: &[Candle]) -> Vec<Point> {
    let lookback = crate::metrics::LOOKBACK_BARS as usize;
    let mut out = Vec::new();
    // Warm up with whatever history we have — metrics that need more bars simply
    // omit early points instead of returning an empty series.
    for i in 0..candles.len() {
        let from = i.saturating_sub(lookback.saturating_sub(1));
        let window = &candles[from..=i];
        let bars: Vec<crate::metrics::BarRow> = window
            .iter()
            .map(|c| {
                crate::metrics::BarRow::market(
                    c.ts, c.open, c.high, c.low, c.close, c.volume, c.turnover,
                )
            })
            .collect();
        let set = crate::metrics::compute_features(&bars);
        if let Some(value) = set.features.get(name).and_then(|v| v.as_f64()) {
            out.push(Point {
                ts: candles[i].ts,
                value,
            });
        }
    }
    out
}

pub fn metric_catalog() -> Value {
    let mut metrics = vec![
        json!({"name":"rsi","requires":["ohlcv.close"],"parameters":{"period":{"type":"integer","min":2,"default":14},"source":{"type":"string","allowed":["open","high","low","close"],"default":"close"},"smoothing":{"type":"string","allowed":["wilder","sma"],"default":"wilder"}}}),
        json!({"name":"ema","requires":["ohlcv.close"],"parameters":{"period":{"type":"integer","min":1,"default":14}}}),
        json!({"name":"sma","requires":["ohlcv.close"],"parameters":{"period":{"type":"integer","min":1,"default":14}}}),
        json!({"name":"atr","requires":["ohlcv.high","ohlcv.low","ohlcv.close"],"parameters":{"period":{"type":"integer","min":1,"default":14}}}),
        json!({"name":"vwap","requires":["ohlcv.high","ohlcv.low","ohlcv.close","ohlcv.volume"],"parameters":{}}),
        json!({"name":"returns","requires":["ohlcv.close"],"parameters":{}}),
        json!({"name":"log_returns","requires":["ohlcv.close"],"parameters":{}}),
        json!({"name":"realized_volatility","requires":["ohlcv.close"],"parameters":{"period":{"type":"integer","min":2,"default":20}}}),
        json!({"name":"cvd","requires":["trades.buy_qty","trades.sell_qty"],"definition":"cumulative(buy_qty - sell_qty)","parameters":{}}),
        json!({"name":"trade_imbalance","requires":["trades.buy_qty","trades.sell_qty"],"definition":"cumulative(buy_qty - sell_qty)","parameters":{}}),
        json!({"name":"hurst","requires":["ohlcv.close"],"parameters":{"window":{"type":"integer","min":16,"default":128}}}),
        json!({"name":"basis","requires":["mark_price","index_price"],"definition":"mark_price - index_price","parameters":{}}),
        json!({"name":"premium","requires":["mark_price","index_price"],"definition":"(mark_price - index_price) / index_price","parameters":{}}),
        json!({"name":"entropy","requires":["ohlcv.close"],"parameters":{}}),
    ];
    for key in crate::metrics::METRIC_KEYS {
        metrics.push(json!({
            "name": key,
            "requires": ["ohlcv"],
            "parameters": {},
            "storage": "function"
        }));
    }
    json!({ "metrics": metrics, "count": metrics.len() })
}

pub fn catalog() -> Value {
    let stored = crate::metrics::METRIC_KEYS;
    json!({
        "functions": [
            {"metric": "rsi", "weight": 1, "parameters": ["period", "source", "smoothing"]},
            {"metric": "ema", "weight": 1, "parameters": ["period", "source"]},
            {"metric": "sma", "weight": 1, "parameters": ["period", "source"]},
            {"metric": "atr", "weight": 1, "parameters": ["period"]},
            {"metric": "vwap", "weight": 1, "parameters": []},
            {"metric": "returns", "weight": 1, "parameters": []},
            {"metric": "log_returns", "weight": 1, "parameters": []},
            {"metric": "volatility", "weight": 2, "parameters": ["period"]},
            {"metric": "cvd", "weight": 2, "parameters": []},
            {"metric": "hurst", "weight": 5, "parameters": ["window"]},
            {"metric": "basis", "weight": 1, "parameters": []},
            {"metric": "premium", "weight": 1, "parameters": []}
        ],
        "catalog_size": stored.len() + 12,
        "series_keys": stored.iter().copied().collect::<Vec<_>>()
    })
}

pub fn source_series(candles: &[Candle], source: &str) -> Vec<f64> {
    candles
        .iter()
        .map(|c| match source {
            "open" => c.open,
            "high" => c.high,
            "low" => c.low,
            "hl2" => (c.high + c.low) / 2.0,
            "hlc3" => (c.high + c.low + c.close) / 3.0,
            "volume" => c.volume,
            _ => c.close,
        })
        .collect()
}

pub fn compute(kind: MetricKind, candles: &[Candle], params: &Value) -> Vec<Point> {
    let period = params.get("period").and_then(|v| v.as_u64()).unwrap_or(14) as usize;
    let window = params
        .get("window")
        .and_then(|v| v.as_u64())
        .unwrap_or(period as u64) as usize;
    let source = params
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or("close");
    let smoothing = params
        .get("smoothing")
        .and_then(|v| v.as_str())
        .unwrap_or("wilder");
    let series = source_series(candles, source);
    let values = match kind {
        MetricKind::Rsi => {
            if smoothing == "sma" {
                rsi_sma(&series, period.max(2))
            } else {
                rsi_wilder(&series, period.max(2))
            }
        }
        MetricKind::Ema => ema(&series, period.max(1)),
        MetricKind::Sma => sma(&series, period.max(1)),
        MetricKind::Atr => atr(candles, period.max(1)),
        MetricKind::Vwap => vwap(candles),
        MetricKind::Returns => returns(&series, false),
        MetricKind::LogReturns => returns(&series, true),
        MetricKind::Volatility => realized_vol(&series, period.max(2)),
        MetricKind::Cvd => cvd(candles),
        MetricKind::Hurst => hurst_series(&series, window.max(16)),
        MetricKind::Basis => basis(candles, false),
        MetricKind::Premium => basis(candles, true),
    };
    candles
        .iter()
        .zip(values)
        .filter_map(|(c, value)| value.map(|value| Point { ts: c.ts, value }))
        .collect()
}

fn rsi_wilder(values: &[f64], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; values.len()];
    if values.len() <= period {
        return out;
    }
    let mut gain = 0.0;
    let mut loss = 0.0;
    for i in 1..=period {
        let delta = values[i] - values[i - 1];
        if delta >= 0.0 {
            gain += delta;
        } else {
            loss -= delta;
        }
    }
    let mut avg_gain = gain / period as f64;
    let mut avg_loss = loss / period as f64;
    out[period] = Some(rsi_from(avg_gain, avg_loss));
    for i in (period + 1)..values.len() {
        let delta = values[i] - values[i - 1];
        let (g, l) = if delta >= 0.0 {
            (delta, 0.0)
        } else {
            (0.0, -delta)
        };
        avg_gain = (avg_gain * (period as f64 - 1.0) + g) / period as f64;
        avg_loss = (avg_loss * (period as f64 - 1.0) + l) / period as f64;
        out[i] = Some(rsi_from(avg_gain, avg_loss));
    }
    out
}

fn rsi_sma(values: &[f64], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; values.len()];
    if values.len() <= period {
        return out;
    }
    for i in period..values.len() {
        let mut gain = 0.0;
        let mut loss = 0.0;
        for j in (i - period + 1)..=i {
            let delta = values[j] - values[j - 1];
            if delta >= 0.0 {
                gain += delta;
            } else {
                loss -= delta;
            }
        }
        out[i] = Some(rsi_from(gain / period as f64, loss / period as f64));
    }
    out
}

fn rsi_from(avg_gain: f64, avg_loss: f64) -> f64 {
    if avg_loss == 0.0 {
        return 100.0;
    }
    let rs = avg_gain / avg_loss;
    100.0 - (100.0 / (1.0 + rs))
}

fn sma(values: &[f64], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; values.len()];
    if period == 0 || values.len() < period {
        return out;
    }
    let mut sum: f64 = values[..period].iter().sum();
    out[period - 1] = Some(sum / period as f64);
    for i in period..values.len() {
        sum += values[i] - values[i - period];
        out[i] = Some(sum / period as f64);
    }
    out
}

fn ema(values: &[f64], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; values.len()];
    if values.is_empty() || period == 0 {
        return out;
    }
    let k = 2.0 / (period as f64 + 1.0);
    let mut prev = values[0];
    out[0] = Some(prev);
    for i in 1..values.len() {
        prev = values[i] * k + prev * (1.0 - k);
        out[i] = Some(prev);
    }
    out
}

fn atr(candles: &[Candle], period: usize) -> Vec<Option<f64>> {
    let mut trs = vec![0.0; candles.len()];
    for (i, c) in candles.iter().enumerate() {
        let prev_close = if i == 0 {
            c.close
        } else {
            candles[i - 1].close
        };
        let tr = (c.high - c.low)
            .max((c.high - prev_close).abs())
            .max((c.low - prev_close).abs());
        trs[i] = tr;
    }
    let mut out = vec![None; candles.len()];
    if candles.len() < period || period == 0 {
        return out;
    }
    let mut avg = trs[..period].iter().sum::<f64>() / period as f64;
    out[period - 1] = Some(avg);
    for i in period..candles.len() {
        avg = (avg * (period as f64 - 1.0) + trs[i]) / period as f64;
        out[i] = Some(avg);
    }
    out
}

fn vwap(candles: &[Candle]) -> Vec<Option<f64>> {
    let mut num = 0.0;
    let mut den = 0.0;
    candles
        .iter()
        .map(|c| {
            let typical = (c.high + c.low + c.close) / 3.0;
            num += typical * c.volume;
            den += c.volume;
            if den == 0.0 {
                None
            } else {
                Some(num / den)
            }
        })
        .collect()
}

fn returns(values: &[f64], log: bool) -> Vec<Option<f64>> {
    let mut out = vec![None; values.len()];
    for i in 1..values.len() {
        let prev = values[i - 1];
        if prev == 0.0 || (log && (prev <= 0.0 || values[i] <= 0.0)) {
            continue;
        }
        out[i] = Some(if log {
            (values[i] / prev).ln()
        } else {
            values[i] / prev - 1.0
        });
    }
    out
}

fn realized_vol(values: &[f64], period: usize) -> Vec<Option<f64>> {
    let rets = returns(values, true);
    let mut out = vec![None; values.len()];
    for i in 0..values.len() {
        if i + 1 < period {
            continue;
        }
        let window: Vec<f64> = rets[i + 1 - period..=i].iter().flatten().copied().collect();
        if window.len() < 2 {
            continue;
        }
        let mean = window.iter().sum::<f64>() / window.len() as f64;
        let var =
            window.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (window.len() - 1) as f64;
        out[i] = Some(var.sqrt());
    }
    out
}

/// Cumulative aggressor delta. Bars without a trade split are omitted, not
/// replaced with close-open.
fn cvd(candles: &[Candle]) -> Vec<Option<f64>> {
    let mut acc = 0.0;
    let mut started = false;
    candles
        .iter()
        .map(|c| match (c.buy_qty, c.sell_qty) {
            (Some(buy), Some(sell)) => {
                acc += buy - sell;
                started = true;
                Some(acc)
            }
            _ if started => Some(acc),
            _ => None,
        })
        .collect()
}

/// `premium` is `(mark - index) / index`. `basis` is `mark - index`.
fn basis(candles: &[Candle], relative: bool) -> Vec<Option<f64>> {
    candles
        .iter()
        .map(|c| match (c.mark_price, c.index_price) {
            (Some(mark), Some(index)) if index != 0.0 => {
                let abs = mark - index;
                Some(if relative { abs / index } else { abs })
            }
            (Some(mark), Some(index)) if !relative => Some(mark - index),
            _ => None,
        })
        .collect()
}

/// Rescaled-range Hurst on a trailing window. Returns a point on each completed window.
fn hurst_series(values: &[f64], window: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; values.len()];
    if values.len() < window {
        return out;
    }
    for i in (window - 1)..values.len() {
        out[i] = hurst(&values[i + 1 - window..=i]);
    }
    out
}

fn hurst(values: &[f64]) -> Option<f64> {
    if values.len() < 16 {
        return None;
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let mut acc = 0.0;
    let mut peak = f64::MIN;
    let mut trough = f64::MAX;
    for v in values {
        acc += v - mean;
        peak = peak.max(acc);
        trough = trough.min(acc);
    }
    let range = peak - trough;
    let var = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / values.len() as f64;
    let std = var.sqrt();
    if std == 0.0 || range <= 0.0 {
        return None;
    }
    Some((range / std).ln() / (values.len() as f64).ln())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn candles(closes: &[f64]) -> Vec<Candle> {
        closes
            .iter()
            .enumerate()
            .map(|(i, close)| Candle {
                ts: Utc
                    .timestamp_millis_opt(1_790_100_000_000 + i as i64 * 300_000)
                    .unwrap(),
                open: *close,
                high: *close + 1.0,
                low: *close - 1.0,
                close: *close,
                volume: 1.0,
                turnover: *close,
                buy_qty: None,
                sell_qty: None,
                mark_price: None,
                index_price: None,
            })
            .collect()
    }

    #[test]
    fn cvd_uses_aggressor_split_not_candle_direction() {
        let mut rows = candles(&[10.0, 9.0]);
        rows[0].buy_qty = Some(5.0);
        rows[0].sell_qty = Some(1.0);
        rows[1].buy_qty = Some(1.0);
        rows[1].sell_qty = Some(4.0);
        let points = compute(MetricKind::Cvd, &rows, &json!({}));
        assert_eq!(points.len(), 2);
        assert!((points[0].value - 4.0).abs() < 1e-9);
        assert!((points[1].value - 1.0).abs() < 1e-9);
    }

    #[test]
    fn basis_is_mark_minus_index() {
        let mut rows = candles(&[100.0]);
        rows[0].mark_price = Some(101.0);
        rows[0].index_price = Some(100.0);
        let basis = compute(MetricKind::Basis, &rows, &json!({}));
        let premium = compute(MetricKind::Premium, &rows, &json!({}));
        assert!((basis[0].value - 1.0).abs() < 1e-9);
        assert!((premium[0].value - 0.01).abs() < 1e-9);
    }

    #[test]
    fn rsi_rises_when_price_only_rises() {
        let closes: Vec<f64> = (0..20).map(|i| 100.0 + i as f64).collect();
        let points = compute(MetricKind::Rsi, &candles(&closes), &json!({"period": 14}));
        assert!(!points.is_empty());
        assert!((points.last().unwrap().value - 100.0).abs() < 1e-9);
    }

    #[test]
    fn rsi_period_changes_the_series() {
        let closes: Vec<f64> = (0..40)
            .map(|i| 100.0 + (i as f64 * 0.7).sin() * 5.0)
            .collect();
        let a = compute(MetricKind::Rsi, &candles(&closes), &json!({"period": 14}));
        let b = compute(MetricKind::Rsi, &candles(&closes), &json!({"period": 8}));
        assert_ne!(a.last().unwrap().value, b.last().unwrap().value);
    }

    #[test]
    fn sma_matches_window_mean() {
        let points = compute(
            MetricKind::Sma,
            &candles(&[1.0, 2.0, 3.0, 4.0]),
            &json!({"period": 2}),
        );
        assert!((points[0].value - 1.5).abs() < 1e-9);
        assert!((points.last().unwrap().value - 3.5).abs() < 1e-9);
    }

    #[test]
    fn compute_units_scale_with_points_and_weight() {
        assert_eq!(compute_units(1000, MetricKind::Rsi), 1);
        assert_eq!(compute_units(100_000, MetricKind::Rsi), 100);
        assert_eq!(compute_units(100_000, MetricKind::Hurst), 500);
    }

    #[test]
    fn catalog_is_not_smaller_than_the_stored_engine() {
        let size = metric_catalog()["count"].as_u64().unwrap();
        assert!(size as usize > crate::metrics::METRIC_KEYS.len());
    }

    #[test]
    fn rsi_period_is_a_parameter_not_a_dataset() {
        let closes: Vec<f64> = (0..40).map(|i| 100.0 + (i as f64 * 0.4).sin()).collect();
        let bars = candles(&closes);
        let a = execute("rsi", &bars, &json!({"period": 14})).unwrap();
        let b = execute("rsi", &bars, &json!({"period": 37})).unwrap();
        assert_ne!(a.last().unwrap().value, b.last().unwrap().value);
    }

    #[test]
    fn insufficient_history_is_an_error() {
        let err = execute("rsi", &candles(&[1.0, 2.0, 3.0]), &json!({"period": 14})).unwrap_err();
        assert_eq!(err.code, "INSUFFICIENT_DATA");
        assert_eq!(err.detail["available"], 3);
    }

    #[test]
    fn entropy_is_a_registered_function() {
        assert!(known("entropy"));
        let closes: Vec<f64> = (0..20).map(|i| 100.0 + i as f64).collect();
        assert!(execute("entropy", &candles(&closes), &json!({})).is_ok());
    }

    #[test]
    fn legacy_catalog_keys_stay_functions() {
        for key in crate::metrics::METRIC_KEYS {
            assert!(known(key), "{key}");
        }
    }
}
