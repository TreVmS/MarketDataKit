pub const LOOKBACK_BARS: i64 = 120;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

#[derive(Clone, Debug)]
pub struct BarRow {
    pub ts: DateTime<Utc>,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub turnover: f64,
    pub oi: Option<f64>,
    pub oi_usdt: Option<f64>,
    pub funding: Option<f64>,
    pub basis: Option<f64>,
    pub cvd_delta: Option<f64>,
    pub buy_qty: Option<f64>,
    pub sell_qty: Option<f64>,
    pub funding_settle: Option<f64>,
    #[cfg(feature = "postgres")]
    pub(crate) gold_computed_at: Option<DateTime<Utc>>,
}

impl BarRow {
    /// Market bar for on-demand metric functions. Nothing here is persisted.
    pub fn market(
        ts: DateTime<Utc>,
        open: f64,
        high: f64,
        low: f64,
        close: f64,
        volume: f64,
        turnover: f64,
    ) -> Self {
        Self {
            ts,
            open,
            high,
            low,
            close,
            volume,
            turnover,
            oi: None,
            oi_usdt: None,
            funding: None,
            basis: None,
            cvd_delta: None,
            buy_qty: None,
            sell_qty: None,
            funding_settle: None,
            #[cfg(feature = "postgres")]
            gold_computed_at: None,
        }
    }
}

/// Canonical top-level metric keys this engine can emit (warmup / missing data may omit some).
///
/// Keep this list explicit: the API catalog must never discover keys by scanning the
/// full `platinum.features` JSONB table.
pub const METRIC_KEYS: [&str; 81] = [
    "acceleration",
    "amihud_illiquidity",
    "atr_14_wilder",
    "atr_distance",
    "atr_normalized_14",
    "autocorr",
    "avwap_session",
    "basis",
    "basis_bps",
    "basis_compression",
    "basis_expansion",
    "basis_percentile",
    "basis_velocity",
    "choppiness_index",
    "cvd",
    "cvd_delta",
    "cvd_divergence",
    "cvd_trend",
    "cvd_zscore",
    "dfa_2",
    "dfa_2_fit_r2",
    "dist_from_high",
    "dist_from_low",
    "dist_from_vwap",
    "efficiency_ratio",
    "entropy",
    "fisher_30",
    "flow_pressure",
    "fractal_dimension",
    "funding",
    "funding_percentile",
    "funding_regime",
    "funding_settle",
    "funding_shock",
    "funding_velocity",
    "funding_zscore",
    "garman_klass_vol",
    "hurst_exponent",
    "kyle_lambda_approx",
    "liquidity_proxy",
    "log_returns_1",
    "macd_12_26_9",
    "macd_histogram_12_26_9",
    "mad",
    "median",
    "momentum_slope",
    "oi",
    "oi_acceleration",
    "oi_delta",
    "oi_delta_pct",
    "oi_delta_usdt",
    "oi_momentum",
    "oi_usdt",
    "oi_velocity",
    "order_flow_proxy",
    "pacf",
    "parabolic_sar",
    "parkinson_vol",
    "percentile",
    "position_in_range",
    "price_curvature",
    "realized_vol_48",
    "realized_volatility",
    "returns_1",
    "roc",
    "rogers_satchell_vol",
    "roll_kurtosis",
    "roll_mean",
    "roll_skew",
    "roll_std",
    "rolling_midprice",
    "rsi_17_sma_14",
    "spread",
    "trend_strength",
    "vol_expansion",
    "vol_percentile",
    "volatility_20",
    "volume_delta",
    "volume_imbalance_1",
    "volume_zscore_20",
    "zscore",
];

pub const METRICS_TOTAL: i32 = METRIC_KEYS.len() as i32;

/// Features for one platinum bar + coverage vs full metric mass.
#[derive(Clone, Debug)]
pub struct FeatureSet {
    pub features: Map<String, Value>,
    pub n_ready: i32,
    pub n_total: i32,
}

/// Compute features JSON for the LAST bar in `bars` (bars sorted ascending by ts).
pub fn compute_features(bars: &[BarRow]) -> FeatureSet {
    let mut map = Map::new();
    if bars.is_empty() {
        return FeatureSet {
            features: map,
            n_ready: 0,
            n_total: METRICS_TOTAL,
        };
    }
    let n = bars.len();
    let last = &bars[n - 1];
    let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
    let log_rets = log_returns(&closes);

    if n >= 2 {
        let prev = closes[n - 2];
        if prev.abs() > 0.0 {
            put(&mut map, "returns_1", (last.close / prev) - 1.0);
        }
        if prev > 0.0 && last.close > 0.0 {
            put(&mut map, "log_returns_1", (last.close / prev).ln());
        }
    }

    if let Some(atr) = wilder_atr(bars, 14) {
        put(&mut map, "atr_14_wilder", atr);
        if last.close.abs() > 0.0 {
            put(&mut map, "atr_normalized_14", atr / last.close);
        }
        if n >= 2 {
            let prev = closes[n - 2];
            put(&mut map, "atr_distance", (last.close - prev) / atr);
        }
    }

    // Bar range as spread proxy (no L2 book in these inputs).
    let mid = (last.high + last.low) / 2.0;
    if mid.abs() > 0.0 {
        put(&mut map, "spread", (last.high - last.low) / mid);
    }

    if let Some(oi) = last.oi {
        put(&mut map, "oi", oi);
    }
    if let Some(oi_usdt) = last.oi_usdt {
        put(&mut map, "oi_usdt", oi_usdt);
    }

    if let Some(rsi_sma) = rsi_wilder_sma(&closes, 17, 14) {
        put(&mut map, "rsi_17_sma_14", rsi_sma);
    }

    if let Some((macd, signal, hist)) = macd(&closes, 12, 26, 9) {
        let mut obj = Map::new();
        put_in(&mut obj, "macd", macd);
        put_in(&mut obj, "signal", signal);
        put_in(&mut obj, "hist", hist);
        map.insert("macd_12_26_9".into(), Value::Object(obj));
        put(&mut map, "macd_histogram_12_26_9", hist);
    }

    if let Some(fisher) = fisher_transform(bars, 30) {
        put(&mut map, "fisher_30", fisher);
    }

    if log_rets.len() >= 20 {
        if let Some(v) = std_dev(&log_rets[log_rets.len() - 20..]) {
            put(&mut map, "volatility_20", v);
        }
        let rv_n = log_rets.len().min(48);
        let window = &log_rets[log_rets.len() - rv_n..];
        put(&mut map, "realized_vol_48", realized_vol(window));
        // Alias for the canonical "Realized Volatility" name.
        put(&mut map, "realized_volatility", realized_vol(window));
    }

    if let Some(sar) = parabolic_sar(bars, 0.02, 0.2) {
        put(&mut map, "parabolic_sar", sar);
    }

    if let Some((avwap, dist_bps)) = avwap_session(bars) {
        let mut obj = Map::new();
        put_in(&mut obj, "avwap", avwap);
        put_in(&mut obj, "dist_bps", dist_bps);
        map.insert("avwap_session".into(), Value::Object(obj));
        put(&mut map, "dist_from_vwap", dist_bps);
    }

    if n >= 20 {
        let vols: Vec<f64> = bars[bars.len() - 20..].iter().map(|b| b.volume).collect();
        if let (Some(mean_v), Some(std_v)) = (mean(&vols), std_dev(&vols)) {
            if std_v > 0.0 {
                put(&mut map, "volume_zscore_20", (last.volume - mean_v) / std_v);
            }
        }
    }

    put(&mut map, "volume_imbalance_1", volume_imbalance(last));
    // Volume delta: prefer tape buy−sell; else change in bar volume.
    if let (Some(buy), Some(sell)) = (last.buy_qty, last.sell_qty) {
        put(&mut map, "volume_delta", buy - sell);
    } else if n >= 2 {
        put(&mut map, "volume_delta", last.volume - bars[n - 2].volume);
    }

    if n >= 21 {
        let w = &bars[n - 21..];
        let c0 = w[0].close;
        let cn = w[w.len() - 1].close;
        let hi = w.iter().map(|b| b.high).fold(f64::NEG_INFINITY, f64::max);
        let lo = w.iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
        let range = hi - lo;
        if range > 0.0 {
            put(&mut map, "trend_strength", (cn - c0).abs() / range);
        }
    }

    if n >= 21 {
        if let Some(er) = efficiency_ratio(&closes, 20) {
            put(&mut map, "efficiency_ratio", er);
        }
    }

    if n >= 15 {
        if let Some(ci) = choppiness_index(bars, 14) {
            put(&mut map, "choppiness_index", ci);
        }
    }

    if log_rets.len() >= 20 {
        let window = log_rets.len().min(100);
        if let Some(h) = hurst_exponent(&log_rets[log_rets.len() - window..]) {
            put(&mut map, "hurst_exponent", h);
            // Mandelbrot: fractal dimension of a series ≈ 2 − H.
            put(&mut map, "fractal_dimension", 2.0 - h);
        }
    }

    if log_rets.len() >= 32 {
        let window = log_rets.len().min(120);
        if let Some((alpha, fit_r2)) = dfa2(&log_rets[log_rets.len() - window..]) {
            put(&mut map, "dfa_2", alpha);
            put(&mut map, "dfa_2_fit_r2", fit_r2);
        }
    }

    if n >= 11 {
        let c_n = closes[n - 11];
        if c_n.abs() > 0.0 {
            put(&mut map, "roc", (last.close / c_n - 1.0) * 100.0);
        }
    }

    if n >= 20 {
        let slope = linreg_slope(&closes[n - 20..]);
        put(&mut map, "momentum_slope", slope);
        if n >= 21 {
            let prev_slope = linreg_slope(&closes[n - 21..n - 1]);
            put(&mut map, "acceleration", slope - prev_slope);
        }
    }

    if n >= 3 {
        let c0 = closes[n - 3];
        let c1 = closes[n - 2];
        let c2 = closes[n - 1];
        if last.close.abs() > 0.0 {
            put(
                &mut map,
                "price_curvature",
                (c2 - 2.0 * c1 + c0) / last.close,
            );
        }
    }

    put(&mut map, "rolling_midprice", (last.high + last.low) / 2.0);

    if n >= 20 {
        let w = &bars[n - 20..];
        let hi = w.iter().map(|b| b.high).fold(f64::NEG_INFINITY, f64::max);
        let lo = w.iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
        let range = hi - lo;
        if range > 0.0 {
            put(&mut map, "position_in_range", (last.close - lo) / range);
        }
        if hi.abs() > 0.0 {
            put(
                &mut map,
                "dist_from_high",
                ((last.close - hi) / hi) * 10_000.0,
            );
        }
        if lo.abs() > 0.0 {
            put(
                &mut map,
                "dist_from_low",
                ((last.close - lo) / lo) * 10_000.0,
            );
        }
    }

    if n >= 20 {
        let w = &bars[n - 20..];
        if let Some(p) = mean(&w.iter().map(parkinson_bar).collect::<Vec<_>>()) {
            put(&mut map, "parkinson_vol", p);
        }
        if let Some(g) = mean(&w.iter().map(garman_klass_bar).collect::<Vec<_>>()) {
            put(&mut map, "garman_klass_vol", g);
        }
        if let Some(r) = mean(&w.iter().map(rogers_satchell_bar).collect::<Vec<_>>()) {
            put(&mut map, "rogers_satchell_vol", r);
        }
    }

    if log_rets.len() >= 20 {
        let rv20_now = realized_vol(&log_rets[log_rets.len() - 20..]);
        let hist_n = log_rets.len().min(48);
        let mut rv20_hist = Vec::new();
        let max_i = hist_n;
        for i in 20..=max_i {
            if log_rets.len() >= i {
                rv20_hist.push(realized_vol(
                    &log_rets[log_rets.len() - i..log_rets.len() - i + 20],
                ));
            }
        }
        if !rv20_hist.is_empty() {
            put(
                &mut map,
                "vol_percentile",
                percentile_rank(&rv20_hist, rv20_now),
            );
        }
        let rv_long = realized_vol(&log_rets[log_rets.len() - hist_n..]);
        if rv_long.abs() > 0.0 {
            put(&mut map, "vol_expansion", rv20_now / rv_long);
        }
    }

    if n >= 2 {
        let max_pct = max_oi_delta_pct(bars);
        let prev = &bars[n - 2];
        let rel = oi_rel_change(prev, last);
        if let Some(pct) = rel.filter(|p| p.abs() <= max_pct) {
            if let (Some(oi_now), Some(oi_prev)) = (last.oi, prev.oi) {
                put(&mut map, "oi_delta", oi_now - oi_prev);
            }
            put(&mut map, "oi_delta_pct", pct);
            if let (Some(u_now), Some(u_prev)) = (last.oi_usdt, prev.oi_usdt) {
                put(&mut map, "oi_delta_usdt", u_now - u_prev);
            }
            let k = 3usize.min(n - 1);
            let mut dsum = 0.0;
            let mut dcount = 0usize;
            for i in (n - k)..n {
                if let Some(p) = oi_rel_change(&bars[i - 1], &bars[i]) {
                    if p.abs() <= max_pct {
                        if let (Some(a), Some(b)) = (bars[i].oi, bars[i - 1].oi) {
                            dsum += a - b;
                            dcount += 1;
                        }
                    }
                }
            }
            if dcount > 0 {
                put(&mut map, "oi_velocity", dsum / dcount as f64);
            }
            if n >= 21 {
                let oi_series: Vec<f64> = bars[n - 20..].iter().filter_map(|b| b.oi).collect();
                if oi_series.len() >= 20 {
                    let slope = linreg_slope(&oi_series);
                    put(&mut map, "oi_momentum", slope);
                    if n >= 22 {
                        let prev_s: Vec<f64> =
                            bars[n - 21..n - 1].iter().filter_map(|b| b.oi).collect();
                        if prev_s.len() >= 20 {
                            put(&mut map, "oi_acceleration", slope - linreg_slope(&prev_s));
                        }
                    }
                }
            }
        }
    }

    if let Some(f) = last.funding {
        put(&mut map, "funding", f);
        if n >= 2 {
            if let Some(f_prev) = bars[n - 2].funding {
                put(&mut map, "funding_velocity", f - f_prev);
            }
        }
        let fund_hist: Vec<f64> = bars[bars.len().saturating_sub(48)..]
            .iter()
            .filter_map(|b| b.funding)
            .collect();
        if fund_hist.len() >= 10 {
            put(
                &mut map,
                "funding_percentile",
                percentile_rank(&fund_hist, f),
            );
            if let (Some(mean_f), Some(std_f)) = (mean(&fund_hist), std_dev(&fund_hist)) {
                if std_f > 0.0 {
                    let z = (f - mean_f) / std_f;
                    put(&mut map, "funding_zscore", z);
                    put(&mut map, "funding_regime", f.signum() * z.abs());
                    if z.abs() > 2.0 {
                        put(&mut map, "funding_shock", z.abs());
                    }
                }
            }
        }
    }

    if let Some(basis) = last.basis {
        put(&mut map, "basis", basis);
        if n >= 2 {
            if let Some(b_prev) = bars[n - 2].basis {
                let vel = basis - b_prev;
                put(&mut map, "basis_velocity", vel);
                put(&mut map, "basis_expansion", vel.abs());
            }
        }
        if n >= 48 {
            let basis_hist: Vec<f64> = bars[bars.len().saturating_sub(48)..]
                .iter()
                .filter_map(|b| b.basis)
                .collect();
            if basis_hist.len() >= 10 {
                put(
                    &mut map,
                    "basis_percentile",
                    percentile_rank(&basis_hist, basis),
                );
            }
        }
        if last.close.abs() > 0.0 {
            put(&mut map, "basis_bps", basis / last.close * 10_000.0);
            put(
                &mut map,
                "basis_compression",
                1.0 / (1.0 + basis.abs() / last.close),
            );
        }
    }

    if let Some(cvd) = last.cvd_delta {
        put(&mut map, "cvd_delta", cvd);
        put(&mut map, "cvd", cvd);
        if n >= 20 {
            let cvd_hist: Vec<f64> = bars[n - 20..].iter().filter_map(|b| b.cvd_delta).collect();
            if cvd_hist.len() >= 10 {
                if let (Some(mean_c), Some(std_c)) = (mean(&cvd_hist), std_dev(&cvd_hist)) {
                    if std_c > 0.0 {
                        put(&mut map, "cvd_zscore", (cvd - mean_c) / std_c);
                    }
                }
            }
            let cvd_series: Vec<f64> = bars[n.saturating_sub(20)..]
                .iter()
                .filter_map(|b| b.cvd_delta)
                .collect();
            if cvd_series.len() >= 10 {
                let cvd_slope = linreg_slope(&cvd_series);
                put(&mut map, "cvd_trend", cvd_slope);
                let price_slice = &closes[closes.len().saturating_sub(cvd_series.len())..];
                if price_slice.len() >= 10 {
                    let price_slope = linreg_slope(price_slice);
                    let div = if price_slope.signum() != cvd_slope.signum() && price_slope != 0.0 {
                        1.0
                    } else {
                        0.0
                    };
                    put(&mut map, "cvd_divergence", div);
                }
            }
        }
        if last.volume.abs() > 0.0 {
            put(&mut map, "flow_pressure", cvd / last.volume);
        }
    }

    if n >= 2 {
        let prev = closes[n - 2];
        if prev.abs() > 0.0 {
            let ret = (last.close / prev) - 1.0;
            let denom = ret.abs().max(1e-12);
            put(&mut map, "liquidity_proxy", last.turnover / denom);
            put(&mut map, "order_flow_proxy", ret * last.volume);
        }
    }

    if n >= 20 && log_rets.len() >= 19 {
        let mut amihud_sum = 0.0;
        let mut amihud_n = 0;
        for i in (n - 20)..n {
            if i == 0 {
                continue;
            }
            let prev = closes[i - 1];
            if prev.abs() > 0.0 && bars[i].volume.abs() > 0.0 {
                amihud_sum += ((bars[i].close / prev) - 1.0).abs() / bars[i].volume;
                amihud_n += 1;
            }
        }
        if amihud_n > 0 {
            put(&mut map, "amihud_illiquidity", amihud_sum / amihud_n as f64);
        }
    }

    if n >= 21 && log_rets.len() >= 20 {
        let mut xs = Vec::with_capacity(20);
        let mut ys = Vec::with_capacity(20);
        for i in (n - 20)..n {
            if i == 0 {
                continue;
            }
            let prev = closes[i - 1];
            if prev.abs() > 0.0 {
                if let Some(cvd) = bars[i].cvd_delta {
                    xs.push(cvd);
                    ys.push((bars[i].close / prev) - 1.0);
                }
            }
        }
        if xs.len() >= 10 {
            if let Some(beta) = ols_slope(&xs, &ys) {
                put(&mut map, "kyle_lambda_approx", beta);
            }
        }
    }

    if log_rets.len() >= 20 {
        let wn = log_rets.len().min(48);
        let w = &log_rets[log_rets.len() - wn..];
        if let Some(m) = mean(w) {
            put(&mut map, "roll_mean", m);
        }
        if let Some(s) = std_dev(w) {
            put(&mut map, "roll_std", s);
            let last_lr = w[w.len() - 1];
            if s > 0.0 {
                if let Some(m) = mean(w) {
                    put(&mut map, "zscore", (last_lr - m) / s);
                }
            }
        }
        if let Some(sk) = skewness(w) {
            put(&mut map, "roll_skew", sk);
        }
        if let Some(ku) = kurtosis_excess(w) {
            put(&mut map, "roll_kurtosis", ku);
        }
        put(&mut map, "entropy", histogram_entropy(w, 10));
        put(&mut map, "percentile", percentile_rank(w, w[w.len() - 1]));
        if let Some(med) = median(w) {
            put(&mut map, "median", med);
        }
        if let Some(mad_v) = mad(w) {
            put(&mut map, "mad", mad_v);
        }
        if let Some(ac) = autocorr(w, 1) {
            put(&mut map, "autocorr", ac);
            put(&mut map, "pacf", pacf_lag1_simple(w));
        }
    }

    if let Some(fs) = last.funding_settle {
        put(&mut map, "funding_settle", fs);
    }

    let n_ready = map.len() as i32;
    FeatureSet {
        features: map,
        n_ready,
        n_total: METRICS_TOTAL,
    }
}

fn max_oi_delta_pct(bars: &[BarRow]) -> f64 {
    if bars.len() < 2 {
        return 0.15;
    }
    let secs = (bars[bars.len() - 1].ts - bars[bars.len() - 2].ts)
        .num_seconds()
        .max(1);
    match secs {
        s if s <= 400 => 0.15,
        s if s <= 1_200 => 0.25,
        s if s <= 4_000 => 0.40,
        s if s <= 20_000 => 0.60,
        _ => 1.50,
    }
}

/// Relative OI change preferring USDT notional (cross-venue $ canon), else coins.
fn oi_rel_change(prev: &BarRow, now: &BarRow) -> Option<f64> {
    match (now.oi_usdt, prev.oi_usdt) {
        (Some(a), Some(b)) if b.abs() > 0.0 => Some((a - b) / b),
        _ => match (now.oi, prev.oi) {
            (Some(a), Some(b)) if b.abs() > 0.0 => Some((a - b) / b),
            _ => None,
        },
    }
}

fn put(map: &mut Map<String, Value>, key: &str, value: f64) {
    if value.is_finite() {
        map.insert(key.into(), Value::from(value));
    }
}

fn put_in(map: &mut Map<String, Value>, key: &str, value: f64) {
    if value.is_finite() {
        map.insert(key.into(), Value::from(value));
    }
}

fn log_returns(closes: &[f64]) -> Vec<f64> {
    let mut out = Vec::with_capacity(closes.len().saturating_sub(1));
    for w in closes.windows(2) {
        if w[0] > 0.0 && w[1] > 0.0 {
            out.push((w[1] / w[0]).ln());
        }
    }
    out
}

fn true_range(prev_close: f64, high: f64, low: f64) -> f64 {
    if prev_close.is_finite() {
        (high - low)
            .max((high - prev_close).abs())
            .max((low - prev_close).abs())
    } else {
        high - low
    }
}

fn wilder_atr(bars: &[BarRow], period: usize) -> Option<f64> {
    if bars.len() < period + 1 {
        return None;
    }
    let mut trs = Vec::with_capacity(bars.len() - 1);
    for i in 1..bars.len() {
        trs.push(true_range(bars[i - 1].close, bars[i].high, bars[i].low));
    }
    if trs.len() < period {
        return None;
    }
    let mut atr = mean(&trs[..period])?;
    for tr in &trs[period..] {
        atr = (atr * (period as f64 - 1.0) + tr) / period as f64;
    }
    Some(atr)
}

fn rsi_wilder_sma(closes: &[f64], rsi_period: usize, sma_period: usize) -> Option<f64> {
    if closes.len() < rsi_period + sma_period {
        return None;
    }
    let mut rsi_vals = Vec::new();
    let mut avg_gain = 0.0;
    let mut avg_loss = 0.0;
    for i in 1..=rsi_period {
        let ch = closes[i] - closes[i - 1];
        if ch > 0.0 {
            avg_gain += ch;
        } else {
            avg_loss -= ch;
        }
    }
    avg_gain /= rsi_period as f64;
    avg_loss /= rsi_period as f64;

    let mut push_rsi = |gain: f64, loss: f64| {
        if loss == 0.0 {
            rsi_vals.push(100.0);
        } else {
            let rs = gain / loss;
            rsi_vals.push(100.0 - 100.0 / (1.0 + rs));
        }
    };
    push_rsi(avg_gain, avg_loss);

    for i in (rsi_period + 1)..closes.len() {
        let ch = closes[i] - closes[i - 1];
        let (gain, loss) = if ch > 0.0 { (ch, 0.0) } else { (0.0, -ch) };
        avg_gain = (avg_gain * (rsi_period as f64 - 1.0) + gain) / rsi_period as f64;
        avg_loss = (avg_loss * (rsi_period as f64 - 1.0) + loss) / rsi_period as f64;
        push_rsi(avg_gain, avg_loss);
    }

    if rsi_vals.len() < sma_period {
        return None;
    }
    mean(&rsi_vals[rsi_vals.len() - sma_period..])
}

fn ema_series(values: &[f64], period: usize) -> Vec<f64> {
    if values.is_empty() || period == 0 {
        return Vec::new();
    }
    let k = 2.0 / (period as f64 + 1.0);
    let mut out = Vec::with_capacity(values.len());
    let mut ema = values[0];
    out.push(ema);
    for &v in &values[1..] {
        ema = v * k + ema * (1.0 - k);
        out.push(ema);
    }
    out
}

fn macd(closes: &[f64], fast: usize, slow: usize, signal_p: usize) -> Option<(f64, f64, f64)> {
    if closes.len() < slow + signal_p {
        return None;
    }
    let ema_fast = ema_series(closes, fast);
    let ema_slow = ema_series(closes, slow);
    let macd_line: Vec<f64> = ema_fast
        .iter()
        .zip(ema_slow.iter())
        .map(|(f, s)| f - s)
        .collect();
    let signal = ema_series(&macd_line, signal_p);
    let m = *macd_line.last()?;
    let s = *signal.last()?;
    Some((m, s, m - s))
}

fn fisher_transform(bars: &[BarRow], period: usize) -> Option<f64> {
    if bars.len() < period {
        return None;
    }
    let w = &bars[bars.len() - period..];
    let high_v = w.iter().map(|b| b.high).fold(f64::NEG_INFINITY, f64::max);
    let low_v = w.iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
    let mid = (w[w.len() - 1].high + w[w.len() - 1].low) / 2.0;
    let range = high_v - low_v;
    if range <= 0.0 {
        return None;
    }
    let mut x = 2.0 * ((mid - low_v) / range - 0.5);
    x = x.clamp(-0.999, 0.999);
    Some(0.5 * ((1.0 + x) / (1.0 - x)).ln())
}

fn realized_vol(log_rets: &[f64]) -> f64 {
    log_rets.iter().map(|r| r * r).sum::<f64>().sqrt()
}

fn parabolic_sar(bars: &[BarRow], af_step: f64, af_max: f64) -> Option<f64> {
    if bars.len() < 3 {
        return None;
    }
    let mut bull = bars[1].close > bars[0].close;
    let mut sar = if bull { bars[0].low } else { bars[0].high };
    let mut ep = if bull { bars[0].high } else { bars[0].low };
    let mut af = af_step;

    for i in 1..bars.len() {
        let b = &bars[i];
        let prev_sar = sar;
        sar = prev_sar + af * (ep - prev_sar);

        if bull {
            sar = sar.min(bars[i - 1].low);
            if i >= 2 {
                sar = sar.min(bars[i - 2].low);
            }
            if b.low < sar {
                bull = false;
                sar = ep;
                ep = b.low;
                af = af_step;
            } else if b.high > ep {
                ep = b.high;
                af = (af + af_step).min(af_max);
            }
        } else {
            sar = sar.max(bars[i - 1].high);
            if i >= 2 {
                sar = sar.max(bars[i - 2].high);
            }
            if b.high > sar {
                bull = true;
                sar = ep;
                ep = b.high;
                af = af_step;
            } else if b.low < ep {
                ep = b.low;
                af = (af + af_step).min(af_max);
            }
        }
    }
    Some(sar)
}

fn avwap_session(bars: &[BarRow]) -> Option<(f64, f64)> {
    let last = bars.last()?;
    let day = last.ts.date_naive();
    let mut cum_pv = 0.0;
    let mut cum_v = 0.0;
    for b in bars.iter().rev() {
        if b.ts.date_naive() != day {
            break;
        }
        let tp = (b.high + b.low + b.close) / 3.0;
        cum_pv += tp * b.volume;
        cum_v += b.volume;
    }
    if cum_v <= 0.0 {
        return None;
    }
    let avwap = cum_pv / cum_v;
    let dist_bps = if avwap.abs() > 0.0 {
        ((last.close - avwap) / avwap) * 10_000.0
    } else {
        f64::NAN
    };
    Some((avwap, dist_bps))
}

fn volume_imbalance(bar: &BarRow) -> f64 {
    if let (Some(buy), Some(sell)) = (bar.buy_qty, bar.sell_qty) {
        let total = buy + sell;
        if total > 0.0 {
            return (buy - sell) / total;
        }
    }
    let range = bar.high - bar.low;
    if range > 0.0 {
        (bar.close - bar.low) / range - 0.5
    } else {
        f64::NAN
    }
}

fn efficiency_ratio(closes: &[f64], n: usize) -> Option<f64> {
    if closes.len() < n + 1 {
        return None;
    }
    let start = closes.len() - n - 1;
    let net = (closes[closes.len() - 1] - closes[start]).abs();
    let mut path = 0.0;
    for i in (start + 1)..closes.len() {
        path += (closes[i] - closes[i - 1]).abs();
    }
    if path > 0.0 {
        Some(net / path)
    } else {
        None
    }
}

fn choppiness_index(bars: &[BarRow], n: usize) -> Option<f64> {
    if bars.len() < n + 1 {
        return None;
    }
    let w = &bars[bars.len() - n - 1..];
    let mut tr_sum = 0.0;
    for i in 1..=n {
        tr_sum += true_range(w[i - 1].close, w[i].high, w[i].low);
    }
    let hi = w[1..=n]
        .iter()
        .map(|b| b.high)
        .fold(f64::NEG_INFINITY, f64::max);
    let lo = w[1..=n].iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
    let range = hi - lo;
    if range <= 0.0 || n as f64 <= 1.0 {
        return None;
    }
    Some(100.0 * (tr_sum / range).log10() / (n as f64).log10())
}

fn hurst_exponent(log_rets: &[f64]) -> Option<f64> {
    if log_rets.len() < 20 {
        return None;
    }
    let n = log_rets.len();
    let mut r_vals = Vec::new();
    let mut s_vals = Vec::new();
    for size in [10usize, 20, 40, 80] {
        if size > n {
            continue;
        }
        let mut rs_acc = 0.0;
        let mut count = 0;
        for start in (0..=n - size).step_by(size) {
            let seg = &log_rets[start..start + size];
            let m = mean(seg)?;
            let mut c = 0.0_f64;
            let mut min_c = 0.0_f64;
            let mut max_c = 0.0_f64;
            for &x in seg {
                c += x - m;
                min_c = min_c.min(c);
                max_c = max_c.max(c);
            }
            let r = max_c - min_c;
            let s = std_dev(seg)?;
            if s > 0.0 {
                rs_acc += r / s;
                count += 1;
            }
        }
        if count > 0 {
            r_vals.push((size as f64).ln());
            s_vals.push((rs_acc / count as f64).ln());
        }
    }
    if r_vals.len() < 2 {
        return None;
    }
    let h = ols_slope(&r_vals, &s_vals)?;
    Some(h.clamp(0.0, 1.0))
}

/// Second-order detrended fluctuation analysis.
/// Returns the log-log scaling exponent and the R² of that scaling fit.
fn dfa2(values: &[f64]) -> Option<(f64, f64)> {
    if values.len() < 32 {
        return None;
    }
    let avg = mean(values)?;
    let mut profile = Vec::with_capacity(values.len());
    let mut cumulative = 0.0;
    for value in values {
        cumulative += value - avg;
        profile.push(cumulative);
    }

    let mut log_scales = Vec::new();
    let mut log_fluctuations = Vec::new();
    for scale in [4usize, 6, 8, 12, 16, 24, 32, 48, 64, 80, 96] {
        if scale * 2 > profile.len() {
            continue;
        }
        let segments = profile.len() / scale;
        let mut residual_sum = 0.0;
        let mut residual_n = 0usize;

        // Use windows from both ends so an incomplete tail does not bias the fit.
        for reverse in [false, true] {
            for segment in 0..segments {
                let start = if reverse {
                    profile.len() - (segment + 1) * scale
                } else {
                    segment * scale
                };
                let slice = &profile[start..start + scale];
                let (a, b, c) = quadratic_fit(slice)?;
                for (idx, observed) in slice.iter().enumerate() {
                    let x = idx as f64;
                    let residual = observed - (a + b * x + c * x * x);
                    residual_sum += residual * residual;
                    residual_n += 1;
                }
            }
        }

        if residual_n > 0 {
            let fluctuation = (residual_sum / residual_n as f64).sqrt();
            if fluctuation.is_finite() && fluctuation > 0.0 {
                log_scales.push((scale as f64).ln());
                log_fluctuations.push(fluctuation.ln());
            }
        }
    }

    if log_scales.len() < 4 {
        return None;
    }
    let alpha = ols_slope(&log_scales, &log_fluctuations)?;
    let intercept = mean(&log_fluctuations)? - alpha * mean(&log_scales)?;
    let y_mean = mean(&log_fluctuations)?;
    let ss_total = log_fluctuations
        .iter()
        .map(|y| (y - y_mean).powi(2))
        .sum::<f64>();
    let ss_residual = log_scales
        .iter()
        .zip(log_fluctuations.iter())
        .map(|(x, y)| (y - (intercept + alpha * x)).powi(2))
        .sum::<f64>();
    if ss_total <= f64::EPSILON {
        return None;
    }
    Some((alpha, (1.0 - ss_residual / ss_total).clamp(0.0, 1.0)))
}

fn quadratic_fit(values: &[f64]) -> Option<(f64, f64, f64)> {
    if values.len() < 4 {
        return None;
    }
    let mut sx = 0.0;
    let mut sx2 = 0.0;
    let mut sx3 = 0.0;
    let mut sx4 = 0.0;
    let mut sy = 0.0;
    let mut sxy = 0.0;
    let mut sx2y = 0.0;
    for (idx, y) in values.iter().enumerate() {
        let x = idx as f64;
        let x2 = x * x;
        sx += x;
        sx2 += x2;
        sx3 += x2 * x;
        sx4 += x2 * x2;
        sy += y;
        sxy += x * y;
        sx2y += x2 * y;
    }
    solve_3x3(
        [
            [values.len() as f64, sx, sx2],
            [sx, sx2, sx3],
            [sx2, sx3, sx4],
        ],
        [sy, sxy, sx2y],
    )
    .map(|v| (v[0], v[1], v[2]))
}

fn solve_3x3(mut matrix: [[f64; 3]; 3], mut rhs: [f64; 3]) -> Option<[f64; 3]> {
    for pivot in 0..3 {
        let mut best = pivot;
        for row in pivot + 1..3 {
            if matrix[row][pivot].abs() > matrix[best][pivot].abs() {
                best = row;
            }
        }
        if matrix[best][pivot].abs() <= f64::EPSILON {
            return None;
        }
        matrix.swap(pivot, best);
        rhs.swap(pivot, best);
        let divisor = matrix[pivot][pivot];
        for col in pivot..3 {
            matrix[pivot][col] /= divisor;
        }
        rhs[pivot] /= divisor;
        for row in 0..3 {
            if row == pivot {
                continue;
            }
            let factor = matrix[row][pivot];
            for col in pivot..3 {
                matrix[row][col] -= factor * matrix[pivot][col];
            }
            rhs[row] -= factor * rhs[pivot];
        }
    }
    Some(rhs)
}

fn linreg_slope(values: &[f64]) -> f64 {
    ols_slope(
        &(0..values.len()).map(|i| i as f64).collect::<Vec<_>>(),
        values,
    )
    .unwrap_or(f64::NAN)
}

fn ols_slope(xs: &[f64], ys: &[f64]) -> Option<f64> {
    if xs.len() != ys.len() || xs.is_empty() {
        return None;
    }
    let mx = mean(xs)?;
    let my = mean(ys)?;
    let mut num = 0.0;
    let mut den = 0.0;
    for i in 0..xs.len() {
        let dx = xs[i] - mx;
        num += dx * (ys[i] - my);
        den += dx * dx;
    }
    if den.abs() > 0.0 {
        Some(num / den)
    } else {
        None
    }
}

fn parkinson_bar(b: &BarRow) -> f64 {
    if b.low > 0.0 && b.high >= b.low {
        let x = (b.high / b.low).ln();
        x * x / (4.0 * 2.0_f64.ln())
    } else {
        f64::NAN
    }
}

fn garman_klass_bar(b: &BarRow) -> f64 {
    if b.low > 0.0 && b.high >= b.low && b.open > 0.0 && b.close > 0.0 {
        0.5 * (b.high / b.low).ln().powi(2)
            - (2.0 * 2.0_f64.ln() - 1.0) * (b.close / b.open).ln().powi(2)
    } else {
        f64::NAN
    }
}

fn rogers_satchell_bar(b: &BarRow) -> f64 {
    if b.open > 0.0 && b.close > 0.0 && b.high > 0.0 && b.low > 0.0 {
        (b.high / b.close).ln() * (b.high / b.open).ln()
            + (b.low / b.close).ln() * (b.low / b.open).ln()
    } else {
        f64::NAN
    }
}

fn mean(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sum = 0.0;
    let mut count = 0usize;
    for v in values {
        if v.is_finite() {
            sum += v;
            count += 1;
        }
    }
    if count == 0 {
        None
    } else {
        Some(sum / count as f64)
    }
}

fn std_dev(values: &[f64]) -> Option<f64> {
    let finite: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.len() < 2 {
        return None;
    }
    let m = mean(&finite)?;
    let var = finite.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (finite.len() as f64 - 1.0);
    Some(var.sqrt())
}

fn median(values: &[f64]) -> Option<f64> {
    let mut finite: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.is_empty() {
        return None;
    }
    finite.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = finite.len() / 2;
    if finite.len() % 2 == 0 {
        Some((finite[mid - 1] + finite[mid]) / 2.0)
    } else {
        Some(finite[mid])
    }
}

fn mad(values: &[f64]) -> Option<f64> {
    let med = median(values)?;
    let devs: Vec<f64> = values
        .iter()
        .filter_map(|v| {
            if v.is_finite() {
                Some((v - med).abs())
            } else {
                None
            }
        })
        .collect();
    median(&devs)
}

fn skewness(values: &[f64]) -> Option<f64> {
    let finite: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.len() < 3 {
        return None;
    }
    let m = mean(&finite)?;
    let s = std_dev(&finite)?;
    if s == 0.0 {
        return None;
    }
    let n = finite.len() as f64;
    let m3 = finite.iter().map(|v| ((v - m) / s).powi(3)).sum::<f64>() / n;
    Some(m3)
}

fn kurtosis_excess(values: &[f64]) -> Option<f64> {
    let finite: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.len() < 4 {
        return None;
    }
    let m = mean(&finite)?;
    let s = std_dev(&finite)?;
    if s == 0.0 {
        return None;
    }
    let n = finite.len() as f64;
    let m4 = finite.iter().map(|v| ((v - m) / s).powi(4)).sum::<f64>() / n;
    Some(m4 - 3.0)
}

fn percentile_rank(hist: &[f64], value: f64) -> f64 {
    if hist.is_empty() {
        return f64::NAN;
    }
    let below = hist.iter().filter(|&&v| v < value).count();
    below as f64 / hist.len() as f64 * 100.0
}

fn histogram_entropy(values: &[f64], bins: usize) -> f64 {
    let finite: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.is_empty() || bins == 0 {
        return f64::NAN;
    }
    let min_v = finite.iter().cloned().fold(f64::INFINITY, f64::min);
    let max_v = finite.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    if (max_v - min_v).abs() < 1e-15 {
        return 0.0;
    }
    let mut counts = vec![0usize; bins];
    for v in &finite {
        let mut idx = ((v - min_v) / (max_v - min_v) * bins as f64) as usize;
        if idx >= bins {
            idx = bins - 1;
        }
        counts[idx] += 1;
    }
    let n = finite.len() as f64;
    let mut ent = 0.0;
    for &c in &counts {
        if c > 0 {
            let p = c as f64 / n;
            ent -= p * p.ln();
        }
    }
    ent
}

fn autocorr(values: &[f64], lag: usize) -> Option<f64> {
    let finite: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.len() <= lag + 1 {
        return None;
    }
    let m = mean(&finite)?;
    let mut num = 0.0;
    let mut den = 0.0;
    for i in lag..finite.len() {
        num += (finite[i] - m) * (finite[i - lag] - m);
    }
    for &v in &finite {
        den += (v - m).powi(2);
    }
    if den.abs() > 0.0 {
        Some(num / den)
    } else {
        None
    }
}

fn pacf_lag1_simple(values: &[f64]) -> f64 {
    let finite: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    let rho = match autocorr(&finite, 1) {
        Some(r) => r,
        None => return f64::NAN,
    };
    if finite.len() < 3 {
        return f64::NAN;
    }
    let residuals: Vec<f64> = (1..finite.len())
        .map(|i| finite[i] - rho * finite[i - 1])
        .collect();
    autocorr(&residuals, 1).unwrap_or(f64::NAN)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn bar(close: f64, vol: f64) -> BarRow {
        BarRow {
            ts: Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap(),
            open: close - 0.5,
            high: close + 1.0,
            low: close - 1.0,
            close,
            volume: vol,
            turnover: close * vol,
            oi: None,
            oi_usdt: None,
            funding: None,
            basis: None,
            cvd_delta: None,
            buy_qty: None,
            sell_qty: None,
            funding_settle: None,
            #[cfg(feature = "postgres")]
            gold_computed_at: None,
        }
    }

    #[test]
    fn sparse_on_short_series() {
        let bars = vec![bar(100.0, 10.0)];
        let f = compute_features(&bars);
        assert_eq!(f.n_total, METRICS_TOTAL);
        assert!(f.features.get("returns_1").is_none());
        assert!(f.features.get("rolling_midprice").is_some());
        assert_eq!(f.n_ready, f.features.len() as i32);
    }

    #[test]
    fn finite_only() {
        let mut bars = Vec::new();
        for i in 0..50 {
            bars.push(bar(100.0 + i as f64 * 0.1, 100.0 + i as f64));
        }
        let f = compute_features(&bars);
        assert!(f.n_ready > 0);
        assert!(f.n_ready <= f.n_total);
        for v in f.features.values() {
            if let Value::Number(n) = v {
                assert!(n.as_f64().unwrap().is_finite());
            }
        }
    }

    fn oi_bar(ts_min: i64, close: f64, oi: f64, oi_usdt: f64) -> BarRow {
        let mut b = bar(close, 10.0);
        b.ts = Utc.timestamp_opt(ts_min * 60, 0).unwrap();
        b.oi = Some(oi);
        b.oi_usdt = Some(oi_usdt);
        b
    }

    #[test]
    fn oi_delta_pct_omits_unit_breaks() {
        let bars = vec![
            oi_bar(0, 100.0, 200_000.0, 20_000_000.0),
            oi_bar(5, 100.0, 3_200_000.0, 320_000_000.0),
        ];
        let f = compute_features(&bars);
        assert!(f.features.get("oi").is_some());
        assert!(f.features.get("oi_usdt").is_some());
        assert!(f.features.get("oi_delta_pct").is_none());
        assert!(f.features.get("oi_delta").is_none());
    }

    #[test]
    fn oi_delta_pct_keeps_sane_moves() {
        let bars = vec![
            oi_bar(0, 100.0, 200_000.0, 20_000_000.0),
            oi_bar(5, 100.0, 201_000.0, 20_100_000.0),
        ];
        let f = compute_features(&bars);
        let pct = f.features.get("oi_delta_pct").unwrap().as_f64().unwrap();
        assert!((pct - 0.005).abs() < 1e-9);
    }

    #[test]
    fn basis_bps_from_close() {
        let mut b = bar(80_000.0, 1.0);
        b.basis = Some(-8.0);
        let f = compute_features(&[b]);
        let bps = f.features.get("basis_bps").unwrap().as_f64().unwrap();
        assert!((bps - (-1.0)).abs() < 1e-9);
    }
}
