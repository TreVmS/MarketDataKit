use super::error::{ApiError, ApiResult};
use crate::timeframe::Timeframe;
use sqlx::{PgPool, Row};

#[derive(Debug, Clone)]
pub struct ResolvedInstrument {
    pub instrument_id: i32,
    pub code: String,
}

/// Resolve `symbol` as instrument_id, full code, BTCUSDT, or BTC-USDT.
pub async fn resolve_instrument(pool: &PgPool, symbol: &str) -> ApiResult<ResolvedInstrument> {
    let raw = symbol.trim();
    if raw.is_empty() {
        return Err(ApiError::BadRequest("symbol is required".into()));
    }

    if let Ok(id) = raw.parse::<i32>() {
        if let Some(row) = fetch_by_id(pool, id).await? {
            return Ok(row);
        }
        return Err(ApiError::NotFound(format!("instrument_id {id} not found")));
    }

    if let Some(row) = fetch_by_code(pool, raw).await? {
        return Ok(row);
    }

    let upper = raw.to_uppercase().replace('/', "-");
    if let Some(row) = fetch_by_code(pool, &upper).await? {
        return Ok(row);
    }

    // BTCUSDT / BTC-USDT / btc_usdt
    let compact = upper.replace(['-', '_'], "");
    if let Some((base, quote)) = split_pair(&compact) {
        if let Some(row) = fetch_by_base_quote(pool, base, quote).await? {
            return Ok(row);
        }
    }

    Err(ApiError::NotFound(format!("instrument '{raw}' not found")))
}

fn split_pair(compact: &str) -> Option<(&str, &str)> {
    const QUOTES: &[&str] = &["USDT", "USDC", "USD", "BTC", "ETH"];
    for q in QUOTES {
        if compact.len() > q.len() && compact.ends_with(q) {
            let base = &compact[..compact.len() - q.len()];
            if !base.is_empty() {
                return Some((base, *q));
            }
        }
    }
    None
}

fn map_row(r: sqlx::postgres::PgRow) -> ResolvedInstrument {
    ResolvedInstrument {
        instrument_id: r.get("instrument_id"),
        code: r.get("code"),
    }
}

async fn fetch_by_id(pool: &PgPool, id: i32) -> ApiResult<Option<ResolvedInstrument>> {
    let row = sqlx::query(
        r#"
        SELECT instrument_id, code
          FROM meta.instruments
         WHERE instrument_id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(map_row))
}

async fn fetch_by_code(pool: &PgPool, code: &str) -> ApiResult<Option<ResolvedInstrument>> {
    let row = sqlx::query(
        r#"
        SELECT instrument_id, code
          FROM meta.instruments
         WHERE code = $1
        "#,
    )
    .bind(code)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(map_row))
}

async fn fetch_by_base_quote(
    pool: &PgPool,
    base: &str,
    quote: &str,
) -> ApiResult<Option<ResolvedInstrument>> {
    let row = sqlx::query(
        r#"
        SELECT instrument_id, code
          FROM meta.instruments
         WHERE upper(base_coin) = $1 AND upper(quote_coin) = $2
         ORDER BY instrument_id
         LIMIT 1
        "#,
    )
    .bind(base)
    .bind(quote)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(map_row))
}

pub fn parse_timeframe(tf: &str) -> ApiResult<String> {
    Timeframe::parse(tf)
        .map(|t| t.as_str().to_string())
        .ok_or_else(|| {
            ApiError::BadRequest(format!(
                "invalid timeframe '{tf}' (expected 5m|15m|1h|4h|1d)"
            ))
        })
}

/// Query-string friendly ints (serde_urlencoded often yields strings).
pub mod qs_i64 {
    use serde::{Deserialize, Deserializer};

    pub fn deser<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum V {
            N(i64),
            S(String),
        }
        match V::deserialize(d)? {
            V::N(n) => Ok(n),
            V::S(s) => s.parse().map_err(serde::de::Error::custom),
        }
    }
}
