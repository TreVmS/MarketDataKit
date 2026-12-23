use anyhow::Result;
use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};
use tracing::debug;

pub const ALL_SILVER_STREAMS: &[&str] = &[
    "ohlcv_5m",
    "oi_5m",
    "funding",
    "funding_pred_5m",
    "basis_5m",
    "cvd_5m",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SilverStream {
    Ohlcv5m,
    Oi5m,
    Funding,
    FundingPred5m,
    Basis5m,
    Cvd5m,
}

impl SilverStream {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ohlcv5m => "ohlcv_5m",
            Self::Oi5m => "oi_5m",
            Self::Funding => "funding",
            Self::FundingPred5m => "funding_pred_5m",
            Self::Basis5m => "basis_5m",
            Self::Cvd5m => "cvd_5m",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ohlcv_5m" => Some(Self::Ohlcv5m),
            "oi_5m" => Some(Self::Oi5m),
            "funding" => Some(Self::Funding),
            "funding_pred_5m" => Some(Self::FundingPred5m),
            "basis_5m" => Some(Self::Basis5m),
            "cvd_5m" => Some(Self::Cvd5m),
            _ => None,
        }
    }
}

/// Full recompute one silver bar from current bronze state. Returns true if a row was written.
pub async fn recompute_key(
    pool: &PgPool,
    stream: &str,
    instrument_id: i32,
    ts: DateTime<Utc>,
) -> Result<bool> {
    let Some(s) = SilverStream::parse(stream) else {
        return Ok(false);
    };
    let wrote = match s {
        SilverStream::Ohlcv5m => recompute_ohlcv(pool, instrument_id, ts).await?,
        SilverStream::Oi5m => recompute_oi(pool, instrument_id, ts).await?,
        SilverStream::Funding => recompute_funding(pool, instrument_id, ts).await?,
        SilverStream::FundingPred5m => recompute_funding_pred(pool, instrument_id, ts).await?,
        SilverStream::Basis5m => recompute_basis(pool, instrument_id, ts).await?,
        SilverStream::Cvd5m => recompute_cvd(pool, instrument_id, ts).await?,
    };
    if wrote {
        debug!(stream, instrument_id, %ts, "silver recomputed");
    }
    Ok(wrote)
}

/// Recompute all instruments for stream over [from, to] (inclusive-ish on bronze ts).
pub async fn recompute_window(
    pool: &PgPool,
    stream: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<u64> {
    let Some(s) = SilverStream::parse(stream) else {
        return Ok(0);
    };
    match s {
        SilverStream::Ohlcv5m => recompute_ohlcv_window(pool, from, to).await,
        SilverStream::Oi5m => recompute_oi_window(pool, from, to).await,
        SilverStream::Funding => recompute_funding_window(pool, from, to).await,
        SilverStream::FundingPred5m => recompute_funding_pred_window(pool, from, to).await,
        SilverStream::Basis5m => recompute_basis_window(pool, from, to).await,
        SilverStream::Cvd5m => recompute_cvd_window(pool, from, to).await,
    }
}

async fn recompute_ohlcv(pool: &PgPool, instrument_id: i32, ts: DateTime<Utc>) -> Result<bool> {
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT s.exchange_id,
                   o.open, o.high, o.low, o.close, o.volume, o.turnover, o.ingested_at
              FROM bronze.ohlcv_5m o
              JOIN meta.instrument_symbols m ON m.symbol_id = o.symbol_id
              JOIN meta.symbols s ON s.symbol_id = o.symbol_id
             WHERE m.instrument_id = $1 AND o.ts = $2
        ),
        med AS (
            SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY close) AS med_close
              FROM src
             WHERE close > 0
        ),
        -- Reject venue closes more than 1.5× from the cross-venue median
        -- is a ticker collision / bad print, not a quote to VWAP in.
        filtered AS (
            SELECT src.*
              FROM src
              CROSS JOIN med
             WHERE med.med_close IS NULL
                OR (src.close >= med.med_close / 1.5 AND src.close <= med.med_close * 1.5)
        ),
        agg AS (
            SELECT
                CASE WHEN COALESCE(SUM(turnover), 0) > 0
                     THEN SUM(open * turnover) / SUM(turnover)
                     ELSE AVG(open) END AS open,
                MAX(high) AS high,
                MIN(low) AS low,
                CASE WHEN COALESCE(SUM(turnover), 0) > 0
                     THEN SUM(close * turnover) / SUM(turnover)
                     ELSE AVG(close) END AS close,
                -- Prefer turnover/close (quote is USDT); raw volume can mix
                -- contracts (OKX) with coins (Binance/Bybit).
                SUM(CASE WHEN turnover > 0 AND close > 0 THEN turnover / close
                         ELSE volume END) AS volume,
                SUM(turnover) AS turnover,
                array_agg(DISTINCT exchange_id ORDER BY exchange_id) AS exchange_ids,
                COUNT(*)::INT AS n_sources,
                MAX(ingested_at) AS bronze_max_ingested_at
              FROM filtered
        )
        INSERT INTO silver.ohlcv_5m (
            instrument_id, ts, open, high, low, close, volume, turnover,
            exchange_ids, n_sources, agg_method, computed_at, bronze_max_ingested_at
        )
        SELECT $1, $2, open, high, low, close, volume, turnover,
               exchange_ids, n_sources, 'turnover_weighted', now(), bronze_max_ingested_at
          FROM agg
         WHERE n_sources > 0
        ON CONFLICT (instrument_id, ts) DO UPDATE SET
            open = EXCLUDED.open,
            high = EXCLUDED.high,
            low = EXCLUDED.low,
            close = EXCLUDED.close,
            volume = EXCLUDED.volume,
            turnover = EXCLUDED.turnover,
            exchange_ids = EXCLUDED.exchange_ids,
            n_sources = EXCLUDED.n_sources,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            bronze_max_ingested_at = EXCLUDED.bronze_max_ingested_at
        "#,
    )
    .bind(instrument_id)
    .bind(ts)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

async fn recompute_ohlcv_window(
    pool: &PgPool,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<u64> {
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT m.instrument_id, o.ts, s.exchange_id,
                   o.open, o.high, o.low, o.close, o.volume, o.turnover, o.ingested_at
              FROM bronze.ohlcv_5m o
              JOIN meta.instrument_symbols m ON m.symbol_id = o.symbol_id
              JOIN meta.symbols s ON s.symbol_id = o.symbol_id
             WHERE o.ts >= $1 AND o.ts < $2
        ),
        med AS (
            SELECT instrument_id, ts,
                   percentile_cont(0.5) WITHIN GROUP (ORDER BY close) AS med_close
              FROM src
             WHERE close > 0
             GROUP BY instrument_id, ts
        ),
        filtered AS (
            SELECT src.*
              FROM src
              JOIN med ON med.instrument_id = src.instrument_id AND med.ts = src.ts
             WHERE src.close >= med.med_close / 1.5 AND src.close <= med.med_close * 1.5
        ),
        agg AS (
            SELECT instrument_id, ts,
                CASE WHEN COALESCE(SUM(turnover), 0) > 0
                     THEN SUM(open * turnover) / SUM(turnover)
                     ELSE AVG(open) END AS open,
                MAX(high) AS high,
                MIN(low) AS low,
                CASE WHEN COALESCE(SUM(turnover), 0) > 0
                     THEN SUM(close * turnover) / SUM(turnover)
                     ELSE AVG(close) END AS close,
                SUM(CASE WHEN turnover > 0 AND close > 0 THEN turnover / close
                         ELSE volume END) AS volume,
                SUM(turnover) AS turnover,
                array_agg(DISTINCT exchange_id ORDER BY exchange_id) AS exchange_ids,
                COUNT(*)::INT AS n_sources,
                MAX(ingested_at) AS bronze_max_ingested_at
              FROM filtered
             GROUP BY instrument_id, ts
        )
        INSERT INTO silver.ohlcv_5m (
            instrument_id, ts, open, high, low, close, volume, turnover,
            exchange_ids, n_sources, agg_method, computed_at, bronze_max_ingested_at
        )
        SELECT instrument_id, ts, open, high, low, close, volume, turnover,
               exchange_ids, n_sources, 'turnover_weighted', now(), bronze_max_ingested_at
          FROM agg
        ON CONFLICT (instrument_id, ts) DO UPDATE SET
            open = EXCLUDED.open,
            high = EXCLUDED.high,
            low = EXCLUDED.low,
            close = EXCLUDED.close,
            volume = EXCLUDED.volume,
            turnover = EXCLUDED.turnover,
            exchange_ids = EXCLUDED.exchange_ids,
            n_sources = EXCLUDED.n_sources,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            bronze_max_ingested_at = EXCLUDED.bronze_max_ingested_at
        "#,
    )
    .bind(from)
    .bind(to)
    .execute(pool)
    .await?;
    Ok(r.rows_affected())
}

async fn recompute_oi(pool: &PgPool, instrument_id: i32, ts: DateTime<Utc>) -> Result<bool> {
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT s.exchange_id, o.open_interest, o.open_interest_value, o.ingested_at,
                   c.close
              FROM bronze.oi_5m o
              JOIN meta.instrument_symbols m ON m.symbol_id = o.symbol_id
              JOIN meta.symbols s ON s.symbol_id = o.symbol_id
              LEFT JOIN bronze.ohlcv_5m c
                ON c.symbol_id = o.symbol_id AND c.ts = o.ts
             WHERE m.instrument_id = $1 AND o.ts = $2
        ),
        norm AS (
            SELECT exchange_id, ingested_at, close, open_interest,
                   bronze.oi_usdt(open_interest, open_interest_value, close) AS oi_usdt
              FROM src
        ),
        scored AS (
            SELECT n.*,
                   CASE WHEN COUNT(*) OVER () <= 1 THEN NULL
                        ELSE (SUM(oi_usdt) OVER () - oi_usdt)
                             / NULLIF(COUNT(*) OVER () - 1, 0)
                   END AS peer_mean
              FROM norm n
             WHERE oi_usdt IS NOT NULL AND oi_usdt >= 0 AND open_interest >= 0
        ),
        agg AS (
            SELECT SUM(oi_usdt) AS open_interest_value,
                   SUM(open_interest) AS open_interest,
                   array_agg(DISTINCT exchange_id ORDER BY exchange_id) AS exchange_ids,
                   COUNT(*)::INT AS n_sources,
                   MAX(ingested_at) AS bronze_max_ingested_at
              FROM scored
             WHERE open_interest >= 0
        )
        INSERT INTO silver.oi_5m (
            instrument_id, ts, open_interest, open_interest_value,
            exchange_ids, n_sources, agg_method, computed_at, bronze_max_ingested_at
        )
        SELECT $1, $2, open_interest, open_interest_value,
               exchange_ids, n_sources, 'normalized_base_quote_sum', now(), bronze_max_ingested_at
          FROM agg
         WHERE n_sources > 0
           AND open_interest_value IS NOT NULL
        ON CONFLICT (instrument_id, ts) DO UPDATE SET
            open_interest = EXCLUDED.open_interest,
            open_interest_value = EXCLUDED.open_interest_value,
            exchange_ids = EXCLUDED.exchange_ids,
            n_sources = EXCLUDED.n_sources,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            bronze_max_ingested_at = EXCLUDED.bronze_max_ingested_at
        "#,
    )
    .bind(instrument_id)
    .bind(ts)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

async fn recompute_oi_window(pool: &PgPool, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<u64> {
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT m.instrument_id, o.ts, s.exchange_id,
                   o.open_interest, o.open_interest_value, o.ingested_at,
                   c.close
              FROM bronze.oi_5m o
              JOIN meta.instrument_symbols m ON m.symbol_id = o.symbol_id
              JOIN meta.symbols s ON s.symbol_id = o.symbol_id
              LEFT JOIN bronze.ohlcv_5m c
                ON c.symbol_id = o.symbol_id AND c.ts = o.ts
             WHERE o.ts >= $1 AND o.ts < $2
        ),
        norm AS (
            SELECT instrument_id, ts, exchange_id, ingested_at, close, open_interest,
                   bronze.oi_usdt(open_interest, open_interest_value, close) AS oi_usdt
              FROM src
        ),
        scored AS (
            SELECT n.*,
                   CASE WHEN COUNT(*) OVER w <= 1 THEN NULL
                        ELSE (SUM(oi_usdt) OVER w - oi_usdt)
                             / NULLIF(COUNT(*) OVER w - 1, 0)
                   END AS peer_mean
              FROM norm n
             WHERE oi_usdt IS NOT NULL AND oi_usdt >= 0 AND open_interest >= 0
            WINDOW w AS (PARTITION BY instrument_id, ts)
        ),
        agg AS (
            SELECT instrument_id, ts,
                   SUM(oi_usdt) AS open_interest_value,
                   SUM(open_interest) AS open_interest,
                   array_agg(DISTINCT exchange_id ORDER BY exchange_id) AS exchange_ids,
                   COUNT(*)::INT AS n_sources,
                   MAX(ingested_at) AS bronze_max_ingested_at
              FROM scored
             WHERE open_interest >= 0
             GROUP BY instrument_id, ts
        )
        INSERT INTO silver.oi_5m (
            instrument_id, ts, open_interest, open_interest_value,
            exchange_ids, n_sources, agg_method, computed_at, bronze_max_ingested_at
        )
        SELECT instrument_id, ts, open_interest, open_interest_value,
               exchange_ids, n_sources, 'normalized_base_quote_sum', now(), bronze_max_ingested_at
          FROM agg
         WHERE open_interest_value IS NOT NULL
        ON CONFLICT (instrument_id, ts) DO UPDATE SET
            open_interest = EXCLUDED.open_interest,
            open_interest_value = EXCLUDED.open_interest_value,
            exchange_ids = EXCLUDED.exchange_ids,
            n_sources = EXCLUDED.n_sources,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            bronze_max_ingested_at = EXCLUDED.bronze_max_ingested_at
        "#,
    )
    .bind(from)
    .bind(to)
    .execute(pool)
    .await?;
    Ok(r.rows_affected())
}

/// OI-weighted funding. Prefer nearest oi_5m within ±2h; if OI missing (live started
/// after settlement), fall back to equal weight so silver still materializes.
/// Funding ts is truncated to the second — Binance history can carry sub-second noise.
/// Hyperliquid and Kraken Futures settle hourly, so their events stay venue-level in bronze: averaging an
/// hourly rate with the 8h settlements that land on the same second would mix units.
async fn recompute_funding(pool: &PgPool, instrument_id: i32, ts: DateTime<Utc>) -> Result<bool> {
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT s.exchange_id,
                   f.funding_rate,
                   COALESCE(
                       bronze.oi_usdt(oi.open_interest, oi.open_interest_value, oi.close),
                       1.0
                   ) AS oi_w,
                   (bronze.oi_usdt(oi.open_interest, oi.open_interest_value, oi.close) IS NOT NULL
                    AND bronze.oi_usdt(oi.open_interest, oi.open_interest_value, oi.close) > 0
                   ) AS has_oi,
                   GREATEST(f.ingested_at, COALESCE(oi.ingested_at, f.ingested_at)) AS ingested_at
              FROM bronze.funding f
              JOIN meta.instrument_symbols m ON m.symbol_id = f.symbol_id
              JOIN meta.symbols s ON s.symbol_id = f.symbol_id
              LEFT JOIN LATERAL (
                    SELECT o.open_interest, o.open_interest_value, o.ingested_at, c.close
                      FROM bronze.oi_5m o
                      LEFT JOIN bronze.ohlcv_5m c
                        ON c.symbol_id = o.symbol_id AND c.ts = o.ts
                     WHERE o.symbol_id = f.symbol_id
                       AND o.ts BETWEEN f.ts - INTERVAL '2 hours' AND f.ts + INTERVAL '2 hours'
                       AND COALESCE(o.open_interest_value, o.open_interest) > 0
                     ORDER BY abs(extract(epoch FROM (o.ts - f.ts))) ASC
                     LIMIT 1
              ) oi ON true
             WHERE m.instrument_id = $1
               AND date_trunc('second', f.ts) = date_trunc('second', $2::timestamptz)
               AND s.exchange_id NOT IN (SELECT exchange_id FROM meta.exchanges WHERE lower(code) IN ('hyperliquid', 'krakenfutures'))
        ),
        agg AS (
            SELECT SUM(funding_rate * oi_w) / NULLIF(SUM(oi_w), 0) AS funding_rate,
                   array_agg(DISTINCT exchange_id ORDER BY exchange_id) AS exchange_ids,
                   COUNT(*)::INT AS n_sources,
                   bool_and(has_oi) AS all_oi,
                   MAX(ingested_at) AS bronze_max_ingested_at
              FROM src
        )
        INSERT INTO silver.funding (
            instrument_id, ts, funding_rate,
            exchange_ids, n_sources, agg_method, computed_at, bronze_max_ingested_at
        )
        SELECT $1, date_trunc('second', $2::timestamptz), funding_rate,
               exchange_ids, n_sources,
               CASE WHEN all_oi THEN 'oi_weighted' ELSE 'equal' END,
               now(), bronze_max_ingested_at
          FROM agg
         WHERE n_sources > 0
        ON CONFLICT (instrument_id, ts) DO UPDATE SET
            funding_rate = EXCLUDED.funding_rate,
            exchange_ids = EXCLUDED.exchange_ids,
            n_sources = EXCLUDED.n_sources,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            bronze_max_ingested_at = EXCLUDED.bronze_max_ingested_at
        "#,
    )
    .bind(instrument_id)
    .bind(ts)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

async fn recompute_funding_window(
    pool: &PgPool,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<u64> {
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT m.instrument_id,
                   date_trunc('second', f.ts) AS ts,
                   s.exchange_id,
                   f.funding_rate,
                   COALESCE(
                       bronze.oi_usdt(oi.open_interest, oi.open_interest_value, oi.close),
                       1.0
                   ) AS oi_w,
                   (bronze.oi_usdt(oi.open_interest, oi.open_interest_value, oi.close) IS NOT NULL
                    AND bronze.oi_usdt(oi.open_interest, oi.open_interest_value, oi.close) > 0
                   ) AS has_oi,
                   GREATEST(f.ingested_at, COALESCE(oi.ingested_at, f.ingested_at)) AS ingested_at
              FROM bronze.funding f
              JOIN meta.instrument_symbols m ON m.symbol_id = f.symbol_id
              JOIN meta.symbols s ON s.symbol_id = f.symbol_id
              LEFT JOIN LATERAL (
                    SELECT o.open_interest, o.open_interest_value, o.ingested_at, c.close
                      FROM bronze.oi_5m o
                      LEFT JOIN bronze.ohlcv_5m c
                        ON c.symbol_id = o.symbol_id AND c.ts = o.ts
                     WHERE o.symbol_id = f.symbol_id
                       AND o.ts BETWEEN f.ts - INTERVAL '2 hours' AND f.ts + INTERVAL '2 hours'
                       AND COALESCE(o.open_interest_value, o.open_interest) > 0
                     ORDER BY abs(extract(epoch FROM (o.ts - f.ts))) ASC
                     LIMIT 1
              ) oi ON true
             WHERE f.ts >= $1 AND f.ts < $2
               AND s.exchange_id NOT IN (SELECT exchange_id FROM meta.exchanges WHERE lower(code) IN ('hyperliquid', 'krakenfutures'))
        ),
        agg AS (
            SELECT instrument_id, ts,
                   SUM(funding_rate * oi_w) / NULLIF(SUM(oi_w), 0) AS funding_rate,
                   array_agg(DISTINCT exchange_id ORDER BY exchange_id) AS exchange_ids,
                   COUNT(*)::INT AS n_sources,
                   bool_and(has_oi) AS all_oi,
                   MAX(ingested_at) AS bronze_max_ingested_at
              FROM src
             GROUP BY instrument_id, ts
        )
        INSERT INTO silver.funding (
            instrument_id, ts, funding_rate,
            exchange_ids, n_sources, agg_method, computed_at, bronze_max_ingested_at
        )
        SELECT instrument_id, ts, funding_rate,
               exchange_ids, n_sources,
               CASE WHEN all_oi THEN 'oi_weighted' ELSE 'equal' END,
               now(), bronze_max_ingested_at
          FROM agg
        ON CONFLICT (instrument_id, ts) DO UPDATE SET
            funding_rate = EXCLUDED.funding_rate,
            exchange_ids = EXCLUDED.exchange_ids,
            n_sources = EXCLUDED.n_sources,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            bronze_max_ingested_at = EXCLUDED.bronze_max_ingested_at
        "#,
    )
    .bind(from)
    .bind(to)
    .execute(pool)
    .await?;
    Ok(r.rows_affected())
}

async fn recompute_funding_pred(
    pool: &PgPool,
    instrument_id: i32,
    ts: DateTime<Utc>,
) -> Result<bool> {
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT s.exchange_id,
                   f.funding_rate,
                   f.next_funding_time,
                   bronze.oi_usdt(oi.open_interest, oi.open_interest_value, c.close) AS oi_w,
                   GREATEST(f.ingested_at, COALESCE(oi.ingested_at, f.ingested_at)) AS ingested_at
              FROM bronze.funding_pred_5m f
              JOIN meta.instrument_symbols m ON m.symbol_id = f.symbol_id
              JOIN meta.symbols s ON s.symbol_id = f.symbol_id
              JOIN bronze.oi_5m oi
                ON oi.symbol_id = f.symbol_id AND oi.ts = f.ts
              LEFT JOIN bronze.ohlcv_5m c
                ON c.symbol_id = f.symbol_id AND c.ts = f.ts
             WHERE m.instrument_id = $1 AND f.ts = $2
               AND bronze.oi_usdt(oi.open_interest, oi.open_interest_value, c.close) > 0
        ),
        agg AS (
            SELECT SUM(funding_rate * oi_w) / SUM(oi_w) AS funding_rate,
                   MIN(next_funding_time) AS next_funding_time,
                   array_agg(DISTINCT exchange_id ORDER BY exchange_id) AS exchange_ids,
                   COUNT(*)::INT AS n_sources,
                   MAX(ingested_at) AS bronze_max_ingested_at
              FROM src
        )
        INSERT INTO silver.funding_pred_5m (
            instrument_id, ts, funding_rate, next_funding_time,
            exchange_ids, n_sources, agg_method, computed_at, bronze_max_ingested_at
        )
        SELECT $1, $2, funding_rate, next_funding_time,
               exchange_ids, n_sources, 'oi_weighted', now(), bronze_max_ingested_at
          FROM agg
         WHERE n_sources > 0
        ON CONFLICT (instrument_id, ts) DO UPDATE SET
            funding_rate = EXCLUDED.funding_rate,
            next_funding_time = EXCLUDED.next_funding_time,
            exchange_ids = EXCLUDED.exchange_ids,
            n_sources = EXCLUDED.n_sources,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            bronze_max_ingested_at = EXCLUDED.bronze_max_ingested_at
        "#,
    )
    .bind(instrument_id)
    .bind(ts)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

async fn recompute_funding_pred_window(
    pool: &PgPool,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<u64> {
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT m.instrument_id, f.ts, s.exchange_id,
                   f.funding_rate, f.next_funding_time,
                   bronze.oi_usdt(oi.open_interest, oi.open_interest_value, c.close) AS oi_w,
                   GREATEST(f.ingested_at, COALESCE(oi.ingested_at, f.ingested_at)) AS ingested_at
              FROM bronze.funding_pred_5m f
              JOIN meta.instrument_symbols m ON m.symbol_id = f.symbol_id
              JOIN meta.symbols s ON s.symbol_id = f.symbol_id
              JOIN bronze.oi_5m oi
                ON oi.symbol_id = f.symbol_id AND oi.ts = f.ts
              LEFT JOIN bronze.ohlcv_5m c
                ON c.symbol_id = f.symbol_id AND c.ts = f.ts
             WHERE f.ts >= $1 AND f.ts < $2
               AND bronze.oi_usdt(oi.open_interest, oi.open_interest_value, c.close) > 0
        ),
        agg AS (
            SELECT instrument_id, ts,
                   SUM(funding_rate * oi_w) / SUM(oi_w) AS funding_rate,
                   MIN(next_funding_time) AS next_funding_time,
                   array_agg(DISTINCT exchange_id ORDER BY exchange_id) AS exchange_ids,
                   COUNT(*)::INT AS n_sources,
                   MAX(ingested_at) AS bronze_max_ingested_at
              FROM src
             GROUP BY instrument_id, ts
        )
        INSERT INTO silver.funding_pred_5m (
            instrument_id, ts, funding_rate, next_funding_time,
            exchange_ids, n_sources, agg_method, computed_at, bronze_max_ingested_at
        )
        SELECT instrument_id, ts, funding_rate, next_funding_time,
               exchange_ids, n_sources, 'oi_weighted', now(), bronze_max_ingested_at
          FROM agg
        ON CONFLICT (instrument_id, ts) DO UPDATE SET
            funding_rate = EXCLUDED.funding_rate,
            next_funding_time = EXCLUDED.next_funding_time,
            exchange_ids = EXCLUDED.exchange_ids,
            n_sources = EXCLUDED.n_sources,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            bronze_max_ingested_at = EXCLUDED.bronze_max_ingested_at
        "#,
    )
    .bind(from)
    .bind(to)
    .execute(pool)
    .await?;
    Ok(r.rows_affected())
}

async fn recompute_basis(pool: &PgPool, instrument_id: i32, ts: DateTime<Utc>) -> Result<bool> {
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT s.exchange_id,
                   b.mark_price, b.index_price, b.basis,
                   COALESCE(
                       bronze.oi_usdt(oi.open_interest, oi.open_interest_value, b.mark_price),
                       1.0
                   ) AS oi_w,
                   GREATEST(b.ingested_at, COALESCE(oi.ingested_at, b.ingested_at)) AS ingested_at
              FROM bronze.basis_5m b
              JOIN meta.instrument_symbols m ON m.symbol_id = b.symbol_id
              JOIN meta.symbols s ON s.symbol_id = b.symbol_id
              LEFT JOIN bronze.oi_5m oi
                ON oi.symbol_id = b.symbol_id AND oi.ts = b.ts
             WHERE m.instrument_id = $1 AND b.ts = $2
        ),
        agg AS (
            SELECT SUM(mark_price * oi_w) / NULLIF(SUM(oi_w), 0) AS mark_price,
                   SUM(index_price * oi_w) / NULLIF(SUM(oi_w), 0) AS index_price,
                   SUM(basis * oi_w) / NULLIF(SUM(oi_w), 0) AS basis,
                   array_agg(DISTINCT exchange_id ORDER BY exchange_id) AS exchange_ids,
                   COUNT(*)::INT AS n_sources,
                   MAX(ingested_at) AS bronze_max_ingested_at
              FROM src
        )
        INSERT INTO silver.basis_5m (
            instrument_id, ts, mark_price, index_price, basis,
            exchange_ids, n_sources, agg_method, computed_at, bronze_max_ingested_at
        )
        SELECT $1, $2, mark_price, index_price, basis,
               exchange_ids, n_sources, 'oi_weighted', now(), bronze_max_ingested_at
          FROM agg
         WHERE n_sources > 0 AND mark_price IS NOT NULL
        ON CONFLICT (instrument_id, ts) DO UPDATE SET
            mark_price = EXCLUDED.mark_price,
            index_price = EXCLUDED.index_price,
            basis = EXCLUDED.basis,
            exchange_ids = EXCLUDED.exchange_ids,
            n_sources = EXCLUDED.n_sources,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            bronze_max_ingested_at = EXCLUDED.bronze_max_ingested_at
        "#,
    )
    .bind(instrument_id)
    .bind(ts)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

async fn recompute_basis_window(
    pool: &PgPool,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<u64> {
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT m.instrument_id, b.ts, s.exchange_id,
                   b.mark_price, b.index_price, b.basis,
                   COALESCE(
                       bronze.oi_usdt(oi.open_interest, oi.open_interest_value, b.mark_price),
                       1.0
                   ) AS oi_w,
                   GREATEST(b.ingested_at, COALESCE(oi.ingested_at, b.ingested_at)) AS ingested_at
              FROM bronze.basis_5m b
              JOIN meta.instrument_symbols m ON m.symbol_id = b.symbol_id
              JOIN meta.symbols s ON s.symbol_id = b.symbol_id
              LEFT JOIN bronze.oi_5m oi
                ON oi.symbol_id = b.symbol_id AND oi.ts = b.ts
             WHERE b.ts >= $1 AND b.ts < $2
        ),
        agg AS (
            SELECT instrument_id, ts,
                   SUM(mark_price * oi_w) / NULLIF(SUM(oi_w), 0) AS mark_price,
                   SUM(index_price * oi_w) / NULLIF(SUM(oi_w), 0) AS index_price,
                   SUM(basis * oi_w) / NULLIF(SUM(oi_w), 0) AS basis,
                   array_agg(DISTINCT exchange_id ORDER BY exchange_id) AS exchange_ids,
                   COUNT(*)::INT AS n_sources,
                   MAX(ingested_at) AS bronze_max_ingested_at
              FROM src
             GROUP BY instrument_id, ts
        )
        INSERT INTO silver.basis_5m (
            instrument_id, ts, mark_price, index_price, basis,
            exchange_ids, n_sources, agg_method, computed_at, bronze_max_ingested_at
        )
        SELECT instrument_id, ts, mark_price, index_price, basis,
               exchange_ids, n_sources, 'oi_weighted', now(), bronze_max_ingested_at
          FROM agg
         WHERE mark_price IS NOT NULL
        ON CONFLICT (instrument_id, ts) DO UPDATE SET
            mark_price = EXCLUDED.mark_price,
            index_price = EXCLUDED.index_price,
            basis = EXCLUDED.basis,
            exchange_ids = EXCLUDED.exchange_ids,
            n_sources = EXCLUDED.n_sources,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            bronze_max_ingested_at = EXCLUDED.bronze_max_ingested_at
        "#,
    )
    .bind(from)
    .bind(to)
    .execute(pool)
    .await?;
    Ok(r.rows_affected())
}

async fn recompute_cvd(pool: &PgPool, instrument_id: i32, ts: DateTime<Utc>) -> Result<bool> {
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT s.exchange_id, c.buy_qty, c.sell_qty, c.delta, c.ingested_at
              FROM bronze.cvd_5m c
              JOIN meta.instrument_symbols m ON m.symbol_id = c.symbol_id
              JOIN meta.symbols s ON s.symbol_id = c.symbol_id
             WHERE m.instrument_id = $1 AND c.ts = $2
        ),
        agg AS (
            SELECT SUM(buy_qty) AS buy_qty,
                   SUM(sell_qty) AS sell_qty,
                   SUM(delta) AS delta,
                   array_agg(DISTINCT exchange_id ORDER BY exchange_id) AS exchange_ids,
                   COUNT(*)::INT AS n_sources,
                   MAX(ingested_at) AS bronze_max_ingested_at
              FROM src
        )
        INSERT INTO silver.cvd_5m (
            instrument_id, ts, buy_qty, sell_qty, delta,
            exchange_ids, n_sources, agg_method, computed_at, bronze_max_ingested_at
        )
        SELECT $1, $2, buy_qty, sell_qty, delta,
               exchange_ids, n_sources, 'sum', now(), bronze_max_ingested_at
          FROM agg
         WHERE n_sources > 0
        ON CONFLICT (instrument_id, ts) DO UPDATE SET
            buy_qty = EXCLUDED.buy_qty,
            sell_qty = EXCLUDED.sell_qty,
            delta = EXCLUDED.delta,
            exchange_ids = EXCLUDED.exchange_ids,
            n_sources = EXCLUDED.n_sources,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            bronze_max_ingested_at = EXCLUDED.bronze_max_ingested_at
        "#,
    )
    .bind(instrument_id)
    .bind(ts)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

async fn recompute_cvd_window(
    pool: &PgPool,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<u64> {
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT m.instrument_id, c.ts, s.exchange_id,
                   c.buy_qty, c.sell_qty, c.delta, c.ingested_at
              FROM bronze.cvd_5m c
              JOIN meta.instrument_symbols m ON m.symbol_id = c.symbol_id
              JOIN meta.symbols s ON s.symbol_id = c.symbol_id
             WHERE c.ts >= $1 AND c.ts < $2
        ),
        agg AS (
            SELECT instrument_id, ts,
                   SUM(buy_qty) AS buy_qty,
                   SUM(sell_qty) AS sell_qty,
                   SUM(delta) AS delta,
                   array_agg(DISTINCT exchange_id ORDER BY exchange_id) AS exchange_ids,
                   COUNT(*)::INT AS n_sources,
                   MAX(ingested_at) AS bronze_max_ingested_at
              FROM src
             GROUP BY instrument_id, ts
        )
        INSERT INTO silver.cvd_5m (
            instrument_id, ts, buy_qty, sell_qty, delta,
            exchange_ids, n_sources, agg_method, computed_at, bronze_max_ingested_at
        )
        SELECT instrument_id, ts, buy_qty, sell_qty, delta,
               exchange_ids, n_sources, 'sum', now(), bronze_max_ingested_at
          FROM agg
        ON CONFLICT (instrument_id, ts) DO UPDATE SET
            buy_qty = EXCLUDED.buy_qty,
            sell_qty = EXCLUDED.sell_qty,
            delta = EXCLUDED.delta,
            exchange_ids = EXCLUDED.exchange_ids,
            n_sources = EXCLUDED.n_sources,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            bronze_max_ingested_at = EXCLUDED.bronze_max_ingested_at
        "#,
    )
    .bind(from)
    .bind(to)
    .execute(pool)
    .await?;
    Ok(r.rows_affected())
}

/// How many mapped bronze rows exist for instrument/stream/ts.
pub async fn bronze_source_count(
    pool: &PgPool,
    stream: &str,
    instrument_id: i32,
    ts: DateTime<Utc>,
) -> Result<i64> {
    let table = match stream {
        "ohlcv_5m" => "bronze.ohlcv_5m",
        "oi_5m" => "bronze.oi_5m",
        "funding" => "bronze.funding",
        "funding_pred_5m" => "bronze.funding_pred_5m",
        "basis_5m" => "bronze.basis_5m",
        "cvd_5m" => "bronze.cvd_5m",
        _ => return Ok(0),
    };
    // table name is from fixed set above
    let sql = format!(
        r#"
        SELECT COUNT(*)::BIGINT AS c
          FROM {table} b
          JOIN meta.instrument_symbols m ON m.symbol_id = b.symbol_id
         WHERE m.instrument_id = $1 AND b.ts = $2
        "#
    );
    let row = sqlx::query(&sql)
        .bind(instrument_id)
        .bind(ts)
        .fetch_one(pool)
        .await?;
    Ok(row.get::<i64, _>("c"))
}

/// True if silver row already exists (revise path can run immediately).
pub async fn silver_exists(
    pool: &PgPool,
    stream: &str,
    instrument_id: i32,
    ts: DateTime<Utc>,
) -> Result<bool> {
    let table = match stream {
        "ohlcv_5m" => "silver.ohlcv_5m",
        "oi_5m" => "silver.oi_5m",
        "funding" => "silver.funding",
        "funding_pred_5m" => "silver.funding_pred_5m",
        "basis_5m" => "silver.basis_5m",
        "cvd_5m" => "silver.cvd_5m",
        _ => return Ok(false),
    };
    let sql = format!("SELECT 1 FROM {table} WHERE instrument_id = $1 AND ts = $2 LIMIT 1");
    let row = sqlx::query(&sql)
        .bind(instrument_id)
        .bind(ts)
        .fetch_optional(pool)
        .await?;
    Ok(row.is_some())
}
