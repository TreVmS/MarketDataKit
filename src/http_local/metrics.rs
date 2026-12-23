use super::error::{ApiError, ApiResult};
use super::resolve::{parse_timeframe, qs_i64, resolve_instrument};
use super::FixtureState as AppState;
use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/metrics/catalog", get(catalog))
        .route("/metrics/latest", get(latest))
        .route("/metrics/history", get(history))
}

#[derive(Debug, serde::Serialize)]
struct PageMeta {
    limit: i64,
    offset: i64,
    count: usize,
}

async fn catalog(State(st): State<AppState>) -> ApiResult<Json<Value>> {
    // Static engine contract. The old DISTINCT jsonb_object_keys query scanned the
    // complete Platinum table and made the Chart/Dashboard picker appear frozen.
    let _ = st;
    let keys = &crate::metrics::METRIC_KEYS[..];

    Ok(Json(json!({
        "source": "compute",
        "n_keys": keys.len(),
        "keys": keys,
    })))
}

#[derive(Debug, Deserialize)]
struct LatestQuery {
    symbol: String,
    #[serde(default = "default_tf")]
    timeframe: String,
}

fn default_tf() -> String {
    "5m".into()
}

async fn latest(
    State(st): State<AppState>,
    Query(q): Query<LatestQuery>,
) -> ApiResult<Json<Value>> {
    let inst = resolve_instrument(&st.pool, &q.symbol).await?;
    let tf = parse_timeframe(&q.timeframe)?;

    let rows = crate::platinum::load_recent_bars(
        &st.pool,
        inst.instrument_id,
        &tf,
        crate::metrics::LOOKBACK_BARS,
    )
    .await?;
    if rows.is_empty() {
        return Err(ApiError::NotFound(format!(
            "no market bars for {}/{}",
            inst.code, tf
        )));
    }
    let set = crate::metrics::compute_features(&rows);
    let ts = rows.last().map(|row| row.ts);
    Ok(Json(json!({
        "instrument_id": inst.instrument_id,
        "symbol": inst.code,
        "timeframe": tf,
        "ts": ts,
        "features": Value::Object(set.features),
        "n_ready": set.n_ready,
        "n_total": set.n_total,
        "source": "compute"
    })))
}

#[derive(Debug, Deserialize)]
struct HistoryQuery {
    symbol: String,
    #[serde(default = "default_tf")]
    timeframe: String,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    #[serde(default = "default_limit", deserialize_with = "qs_i64::deser")]
    limit: i64,
    #[serde(default, deserialize_with = "qs_i64::deser")]
    offset: i64,
    /// Comma-separated feature keys; omit to return full jsonb.
    keys: Option<String>,
}

fn default_limit() -> i64 {
    500
}

async fn history(
    State(st): State<AppState>,
    Query(q): Query<HistoryQuery>,
) -> ApiResult<Json<Value>> {
    let inst = resolve_instrument(&st.pool, &q.symbol).await?;
    let tf = parse_timeframe(&q.timeframe)?;
    let limit = q.limit.clamp(1, 5000);
    let offset = q.offset.clamp(0, 5_000);
    // Chart clients pass `from` as a lower bound + `limit`. ASC+LIMIT would
    // drop the newest bars; the pane then forward-fills a flat RSI/etc.
    let key_list: Option<Vec<String>> = q.keys.as_ref().map(|s| {
        s.split(',')
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect()
    });
    let lookback = crate::metrics::LOOKBACK_BARS as usize;
    let fetch = (limit + offset + crate::metrics::LOOKBACK_BARS).max(1);
    let _ = (q.from, q.to); // reserved: clients may still send bounds; we serve newest tail
    let rows = crate::platinum::load_recent_bars(&st.pool, inst.instrument_id, &tf, fetch).await?;

    // Emit up to `limit` newest points after `offset`. Use whatever history is
    // available — do NOT require a full LOOKBACK_BARS prefix (fresh collectors
    // often have <120 bars; the old `.max(lookback)` gate returned empty data).
    let end = rows.len().saturating_sub(offset as usize);
    let start = end.saturating_sub(limit as usize);
    let mut data = Vec::with_capacity(end.saturating_sub(start));
    for i in start..end {
        let from = i.saturating_sub(lookback.saturating_sub(1));
        let set = crate::metrics::compute_features(&rows[from..=i]);
        let mut features = Value::Object(set.features);
        if let Some(ref keys) = key_list {
            if let Some(obj) = features.as_object() {
                let mut filtered = serde_json::Map::new();
                for k in keys {
                    if let Some(v) = obj.get(k) {
                        filtered.insert(k.clone(), v.clone());
                    }
                }
                features = Value::Object(filtered);
            }
        }
        data.push(json!({
            "instrument_id": inst.instrument_id,
            "symbol": inst.code,
            "timeframe": tf,
            "ts": rows[i].ts,
            "features": features,
            "n_ready": set.n_ready,
            "n_total": set.n_total,
            "source": "compute"
        }));
    }
    let count = data.len();

    Ok(Json(json!({
        "data": data,
        "page": PageMeta { limit, offset, count }
    })))
}
