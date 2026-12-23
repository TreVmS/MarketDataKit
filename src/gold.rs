use crate::timeframe::{Timeframe, TF_5M_MS};
use anyhow::Result;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sqlx::{PgPool, Row};
use tracing::debug;

pub const ALL_GOLD_STREAMS: &[&str] = &["ohlcv", "oi", "funding_pred", "basis", "cvd"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoldStream {
    Ohlcv,
    Oi,
    FundingPred,
    Basis,
    Cvd,
}

impl GoldStream {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ohlcv => "ohlcv",
            Self::Oi => "oi",
            Self::FundingPred => "funding_pred",
            Self::Basis => "basis",
            Self::Cvd => "cvd",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ohlcv" => Some(Self::Ohlcv),
            "oi" => Some(Self::Oi),
            "funding_pred" => Some(Self::FundingPred),
            "basis" => Some(Self::Basis),
            "cvd" => Some(Self::Cvd),
            _ => None,
        }
    }

    pub fn silver_table(self) -> &'static str {
        match self {
            Self::Ohlcv => "silver.ohlcv_5m",
            Self::Oi => "silver.oi_5m",
            Self::FundingPred => "silver.funding_pred_5m",
            Self::Basis => "silver.basis_5m",
            Self::Cvd => "silver.cvd_5m",
        }
    }
}

/// Map silver dirty stream → gold stream name (None = not rolled into gold).
pub fn gold_stream_from_silver(silver_stream: &str) -> Option<&'static str> {
    match silver_stream {
        "ohlcv_5m" => Some("ohlcv"),
        "oi_5m" => Some("oi"),
        "funding_pred_5m" => Some("funding_pred"),
        "basis_5m" => Some("basis"),
        "cvd_5m" => Some("cvd"),
        "funding" => None,
        _ => None,
    }
}

pub async fn recompute_key(
    pool: &PgPool,
    stream: &str,
    instrument_id: i32,
    timeframe: &str,
    ts: DateTime<Utc>,
    grace_ms: u64,
) -> Result<bool> {
    let Some(s) = GoldStream::parse(stream) else {
        return Ok(false);
    };
    let Some(tf) = Timeframe::parse(timeframe) else {
        return Ok(false);
    };
    // A 5m bar is complete as soon as its Silver row exists. Its UPSERT
    // query already checks source presence, so skip separate existence/count reads.
    if tf != Timeframe::M5 && !bucket_ready(pool, s, instrument_id, tf, ts, grace_ms).await? {
        return Ok(false);
    }
    let wrote = match s {
        GoldStream::Ohlcv => recompute_ohlcv(pool, instrument_id, tf, ts).await?,
        GoldStream::Oi => recompute_oi(pool, instrument_id, tf, ts).await?,
        GoldStream::FundingPred => recompute_funding_pred(pool, instrument_id, tf, ts).await?,
        GoldStream::Basis => recompute_basis(pool, instrument_id, tf, ts).await?,
        GoldStream::Cvd => recompute_cvd(pool, instrument_id, tf, ts).await?,
    };
    if wrote {
        debug!(stream, timeframe, instrument_id, %ts, "gold recomputed");
    }
    Ok(wrote)
}

pub async fn recompute_window(
    pool: &PgPool,
    stream: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<u64> {
    let Some(s) = GoldStream::parse(stream) else {
        return Ok(0);
    };
    let mut total = 0u64;
    for tf in Timeframe::ALL {
        total += match s {
            GoldStream::Ohlcv => recompute_ohlcv_window(pool, tf, from, to).await?,
            GoldStream::Oi => recompute_oi_window(pool, tf, from, to).await?,
            GoldStream::FundingPred => recompute_funding_pred_window(pool, tf, from, to).await?,
            GoldStream::Basis => recompute_basis_window(pool, tf, from, to).await?,
            GoldStream::Cvd => recompute_cvd_window(pool, tf, from, to).await?,
        };
    }
    Ok(total)
}

fn bucket_end(ts: DateTime<Utc>, tf: Timeframe) -> DateTime<Utc> {
    ts + ChronoDuration::milliseconds(tf.duration_ms())
}

async fn base_bar_count(
    pool: &PgPool,
    stream: GoldStream,
    instrument_id: i32,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<i64> {
    let sql = format!(
        "SELECT COUNT(*)::bigint AS n FROM {} WHERE instrument_id = $1 AND ts >= $2 AND ts < $3",
        stream.silver_table()
    );
    let row = sqlx::query(&sql)
        .bind(instrument_id)
        .bind(from)
        .bind(to)
        .fetch_one(pool)
        .await?;
    Ok(row.get::<i64, _>("n"))
}

/// Ready when complete base coverage, or bucket closed + grace, or gold row already exists (revise).
async fn bucket_ready(
    pool: &PgPool,
    stream: GoldStream,
    instrument_id: i32,
    tf: Timeframe,
    ts: DateTime<Utc>,
    grace_ms: u64,
) -> Result<bool> {
    if gold_exists(pool, stream, instrument_id, tf, ts).await? {
        return Ok(true);
    }
    let end = bucket_end(ts, tf);
    let have = base_bar_count(pool, stream, instrument_id, ts, end).await?;
    if have <= 0 {
        return Ok(false);
    }
    if have >= tf.expected_base_bars() {
        return Ok(true);
    }
    let ready_at = end + ChronoDuration::milliseconds(grace_ms as i64);
    Ok(Utc::now() >= ready_at)
}

async fn gold_exists(
    pool: &PgPool,
    stream: GoldStream,
    instrument_id: i32,
    tf: Timeframe,
    ts: DateTime<Utc>,
) -> Result<bool> {
    let table = match stream {
        GoldStream::Ohlcv => "gold.ohlcv",
        GoldStream::Oi => "gold.oi",
        GoldStream::FundingPred => "gold.funding_pred",
        GoldStream::Basis => "gold.basis",
        GoldStream::Cvd => "gold.cvd",
    };
    let sql = format!(
        "SELECT 1 FROM {} WHERE instrument_id = $1 AND timeframe = $2 AND ts = $3 LIMIT 1",
        table
    );
    let row = sqlx::query(&sql)
        .bind(instrument_id)
        .bind(tf.as_str())
        .bind(ts)
        .fetch_optional(pool)
        .await?;
    Ok(row.is_some())
}

fn agg_method_for(tf: Timeframe, kind: &str) -> &'static str {
    if tf == Timeframe::M5 {
        "copy_5m"
    } else {
        match kind {
            "ohlcv" => "ohlcv_resample",
            "sum" => "sum",
            _ => "last",
        }
    }
}

async fn recompute_ohlcv(
    pool: &PgPool,
    instrument_id: i32,
    tf: Timeframe,
    ts: DateTime<Utc>,
) -> Result<bool> {
    let end = bucket_end(ts, tf);
    let method = agg_method_for(tf, "ohlcv");
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT open, high, low, close, volume, turnover, computed_at, ts
              FROM silver.ohlcv_5m
             WHERE instrument_id = $1 AND ts >= $2 AND ts < $3
        ),
        agg AS (
            SELECT
                (array_agg(open ORDER BY ts))[1] AS open,
                MAX(high) AS high,
                MIN(low) AS low,
                (array_agg(close ORDER BY ts DESC))[1] AS close,
                SUM(volume) AS volume,
                SUM(turnover) AS turnover,
                COUNT(*)::int AS n_base_bars,
                MAX(computed_at) AS silver_max_computed_at
              FROM src
        )
        INSERT INTO gold.ohlcv (
            instrument_id, timeframe, ts, open, high, low, close, volume, turnover,
            n_base_bars, agg_method, computed_at, silver_max_computed_at
        )
        SELECT $1, $4, $2, open, high, low, close, volume, turnover,
               n_base_bars, $5, now(), silver_max_computed_at
          FROM agg
         WHERE n_base_bars > 0
        ON CONFLICT (instrument_id, timeframe, ts) DO UPDATE SET
            open = EXCLUDED.open,
            high = EXCLUDED.high,
            low = EXCLUDED.low,
            close = EXCLUDED.close,
            volume = EXCLUDED.volume,
            turnover = EXCLUDED.turnover,
            n_base_bars = EXCLUDED.n_base_bars,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            silver_max_computed_at = EXCLUDED.silver_max_computed_at
        "#,
    )
    .bind(instrument_id)
    .bind(ts)
    .bind(end)
    .bind(tf.as_str())
    .bind(method)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

async fn recompute_ohlcv_window(
    pool: &PgPool,
    tf: Timeframe,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<u64> {
    let step_ms = tf.duration_ms();
    let method = agg_method_for(tf, "ohlcv");
    // Align window to TF grid; include buckets that overlap [from, to).
    let from_ms = crate::timeframe::floor_tf_ms(from.timestamp_millis(), tf);
    let sql = format!(
        r#"
        WITH bounds AS (
            SELECT $1::timestamptz AS from_ts, $2::timestamptz AS to_ts
        ),
        buckets AS (
            SELECT DISTINCT
                   instrument_id,
                   to_timestamp(
                     (floor(extract(epoch from ts) * 1000 / {step})::bigint * {step}) / 1000.0
                   ) AS bucket_ts
              FROM silver.ohlcv_5m, bounds
             WHERE ts >= bounds.from_ts AND ts < bounds.to_ts
        ),
        src AS (
            SELECT b.instrument_id, b.bucket_ts,
                   o.open, o.high, o.low, o.close, o.volume, o.turnover, o.computed_at, o.ts
              FROM buckets b
              JOIN silver.ohlcv_5m o
                ON o.instrument_id = b.instrument_id
               AND o.ts >= b.bucket_ts
               AND o.ts < b.bucket_ts + make_interval(secs => {secs})
        ),
        agg AS (
            SELECT instrument_id, bucket_ts,
                   (array_agg(open ORDER BY ts))[1] AS open,
                   MAX(high) AS high,
                   MIN(low) AS low,
                   (array_agg(close ORDER BY ts DESC))[1] AS close,
                   SUM(volume) AS volume,
                   SUM(turnover) AS turnover,
                   COUNT(*)::int AS n_base_bars,
                   MAX(computed_at) AS silver_max_computed_at
              FROM src
             GROUP BY instrument_id, bucket_ts
        )
        INSERT INTO gold.ohlcv (
            instrument_id, timeframe, ts, open, high, low, close, volume, turnover,
            n_base_bars, agg_method, computed_at, silver_max_computed_at
        )
        SELECT instrument_id, $3, bucket_ts, open, high, low, close, volume, turnover,
               n_base_bars, $4, now(), silver_max_computed_at
          FROM agg
         WHERE n_base_bars > 0
           AND bucket_ts >= $5
           AND bucket_ts < $2
        ON CONFLICT (instrument_id, timeframe, ts) DO UPDATE SET
            open = EXCLUDED.open,
            high = EXCLUDED.high,
            low = EXCLUDED.low,
            close = EXCLUDED.close,
            volume = EXCLUDED.volume,
            turnover = EXCLUDED.turnover,
            n_base_bars = EXCLUDED.n_base_bars,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            silver_max_computed_at = EXCLUDED.silver_max_computed_at
        "#,
        step = step_ms,
        secs = step_ms / 1000
    );
    let r = sqlx::query(&sql)
        .bind(from)
        .bind(to)
        .bind(tf.as_str())
        .bind(method)
        .bind(crate::timeframe::ms_to_utc(from_ms))
        .execute(pool)
        .await?;
    Ok(r.rows_affected())
}

async fn recompute_oi(
    pool: &PgPool,
    instrument_id: i32,
    tf: Timeframe,
    ts: DateTime<Utc>,
) -> Result<bool> {
    let end = bucket_end(ts, tf);
    let method = agg_method_for(tf, "last");
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT open_interest, open_interest_value, computed_at, ts
              FROM silver.oi_5m
             WHERE instrument_id = $1 AND ts >= $2 AND ts < $3
        ),
        last_row AS (
            SELECT open_interest, open_interest_value, computed_at
              FROM src
             ORDER BY ts DESC
             LIMIT 1
        ),
        agg AS (
            SELECT
                (SELECT open_interest FROM last_row) AS open_interest,
                (SELECT open_interest_value FROM last_row) AS open_interest_value,
                COUNT(*)::int AS n_base_bars,
                MAX(computed_at) AS silver_max_computed_at
              FROM src
        )
        INSERT INTO gold.oi (
            instrument_id, timeframe, ts, open_interest, open_interest_value,
            n_base_bars, agg_method, computed_at, silver_max_computed_at
        )
        SELECT $1, $4, $2, open_interest, open_interest_value,
               n_base_bars, $5, now(), silver_max_computed_at
          FROM agg
         WHERE n_base_bars > 0
        ON CONFLICT (instrument_id, timeframe, ts) DO UPDATE SET
            open_interest = EXCLUDED.open_interest,
            open_interest_value = EXCLUDED.open_interest_value,
            n_base_bars = EXCLUDED.n_base_bars,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            silver_max_computed_at = EXCLUDED.silver_max_computed_at
        "#,
    )
    .bind(instrument_id)
    .bind(ts)
    .bind(end)
    .bind(tf.as_str())
    .bind(method)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

async fn recompute_oi_window(
    pool: &PgPool,
    tf: Timeframe,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<u64> {
    let step_ms = tf.duration_ms();
    let method = agg_method_for(tf, "last");
    let from_ms = crate::timeframe::floor_tf_ms(from.timestamp_millis(), tf);
    let sql = format!(
        r#"
        WITH buckets AS (
            SELECT DISTINCT
                   instrument_id,
                   to_timestamp(
                     (floor(extract(epoch from ts) * 1000 / {step})::bigint * {step}) / 1000.0
                   ) AS bucket_ts
              FROM silver.oi_5m
             WHERE ts >= $1 AND ts < $2
        ),
        ranked AS (
            SELECT b.instrument_id, b.bucket_ts,
                   o.open_interest, o.open_interest_value, o.computed_at, o.ts,
                   row_number() OVER (PARTITION BY b.instrument_id, b.bucket_ts ORDER BY o.ts DESC) AS rn,
                   COUNT(*) OVER (PARTITION BY b.instrument_id, b.bucket_ts) AS n_base_bars,
                   MAX(o.computed_at) OVER (PARTITION BY b.instrument_id, b.bucket_ts) AS silver_max_computed_at
              FROM buckets b
              JOIN silver.oi_5m o
                ON o.instrument_id = b.instrument_id
               AND o.ts >= b.bucket_ts
               AND o.ts < b.bucket_ts + make_interval(secs => {secs})
        )
        INSERT INTO gold.oi (
            instrument_id, timeframe, ts, open_interest, open_interest_value,
            n_base_bars, agg_method, computed_at, silver_max_computed_at
        )
        SELECT instrument_id, $3, bucket_ts, open_interest, open_interest_value,
               n_base_bars::int, $4, now(), silver_max_computed_at
          FROM ranked
         WHERE rn = 1
           AND n_base_bars > 0
           AND bucket_ts >= $5
           AND bucket_ts < $2
        ON CONFLICT (instrument_id, timeframe, ts) DO UPDATE SET
            open_interest = EXCLUDED.open_interest,
            open_interest_value = EXCLUDED.open_interest_value,
            n_base_bars = EXCLUDED.n_base_bars,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            silver_max_computed_at = EXCLUDED.silver_max_computed_at
        "#,
        step = step_ms,
        secs = step_ms / 1000
    );
    let r = sqlx::query(&sql)
        .bind(from)
        .bind(to)
        .bind(tf.as_str())
        .bind(method)
        .bind(crate::timeframe::ms_to_utc(from_ms))
        .execute(pool)
        .await?;
    Ok(r.rows_affected())
}

async fn recompute_funding_pred(
    pool: &PgPool,
    instrument_id: i32,
    tf: Timeframe,
    ts: DateTime<Utc>,
) -> Result<bool> {
    let end = bucket_end(ts, tf);
    let method = agg_method_for(tf, "last");
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT funding_rate, next_funding_time, computed_at, ts
              FROM silver.funding_pred_5m
             WHERE instrument_id = $1 AND ts >= $2 AND ts < $3
        ),
        last_row AS (
            SELECT funding_rate, next_funding_time
              FROM src
             ORDER BY ts DESC
             LIMIT 1
        ),
        agg AS (
            SELECT
                (SELECT funding_rate FROM last_row) AS funding_rate,
                (SELECT next_funding_time FROM last_row) AS next_funding_time,
                COUNT(*)::int AS n_base_bars,
                MAX(computed_at) AS silver_max_computed_at
              FROM src
        )
        INSERT INTO gold.funding_pred (
            instrument_id, timeframe, ts, funding_rate, next_funding_time,
            n_base_bars, agg_method, computed_at, silver_max_computed_at
        )
        SELECT $1, $4, $2, funding_rate, next_funding_time,
               n_base_bars, $5, now(), silver_max_computed_at
          FROM agg
         WHERE n_base_bars > 0
        ON CONFLICT (instrument_id, timeframe, ts) DO UPDATE SET
            funding_rate = EXCLUDED.funding_rate,
            next_funding_time = EXCLUDED.next_funding_time,
            n_base_bars = EXCLUDED.n_base_bars,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            silver_max_computed_at = EXCLUDED.silver_max_computed_at
        "#,
    )
    .bind(instrument_id)
    .bind(ts)
    .bind(end)
    .bind(tf.as_str())
    .bind(method)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

async fn recompute_funding_pred_window(
    pool: &PgPool,
    tf: Timeframe,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<u64> {
    let step_ms = tf.duration_ms();
    let method = agg_method_for(tf, "last");
    let from_ms = crate::timeframe::floor_tf_ms(from.timestamp_millis(), tf);
    let sql = format!(
        r#"
        WITH buckets AS (
            SELECT DISTINCT
                   instrument_id,
                   to_timestamp(
                     (floor(extract(epoch from ts) * 1000 / {step})::bigint * {step}) / 1000.0
                   ) AS bucket_ts
              FROM silver.funding_pred_5m
             WHERE ts >= $1 AND ts < $2
        ),
        ranked AS (
            SELECT b.instrument_id, b.bucket_ts,
                   o.funding_rate, o.next_funding_time, o.computed_at, o.ts,
                   row_number() OVER (PARTITION BY b.instrument_id, b.bucket_ts ORDER BY o.ts DESC) AS rn,
                   COUNT(*) OVER (PARTITION BY b.instrument_id, b.bucket_ts) AS n_base_bars,
                   MAX(o.computed_at) OVER (PARTITION BY b.instrument_id, b.bucket_ts) AS silver_max_computed_at
              FROM buckets b
              JOIN silver.funding_pred_5m o
                ON o.instrument_id = b.instrument_id
               AND o.ts >= b.bucket_ts
               AND o.ts < b.bucket_ts + make_interval(secs => {secs})
        )
        INSERT INTO gold.funding_pred (
            instrument_id, timeframe, ts, funding_rate, next_funding_time,
            n_base_bars, agg_method, computed_at, silver_max_computed_at
        )
        SELECT instrument_id, $3, bucket_ts, funding_rate, next_funding_time,
               n_base_bars::int, $4, now(), silver_max_computed_at
          FROM ranked
         WHERE rn = 1
           AND n_base_bars > 0
           AND bucket_ts >= $5
           AND bucket_ts < $2
        ON CONFLICT (instrument_id, timeframe, ts) DO UPDATE SET
            funding_rate = EXCLUDED.funding_rate,
            next_funding_time = EXCLUDED.next_funding_time,
            n_base_bars = EXCLUDED.n_base_bars,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            silver_max_computed_at = EXCLUDED.silver_max_computed_at
        "#,
        step = step_ms,
        secs = step_ms / 1000
    );
    let r = sqlx::query(&sql)
        .bind(from)
        .bind(to)
        .bind(tf.as_str())
        .bind(method)
        .bind(crate::timeframe::ms_to_utc(from_ms))
        .execute(pool)
        .await?;
    Ok(r.rows_affected())
}

async fn recompute_basis(
    pool: &PgPool,
    instrument_id: i32,
    tf: Timeframe,
    ts: DateTime<Utc>,
) -> Result<bool> {
    let end = bucket_end(ts, tf);
    let method = agg_method_for(tf, "last");
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT mark_price, index_price, basis, computed_at, ts
              FROM silver.basis_5m
             WHERE instrument_id = $1 AND ts >= $2 AND ts < $3
        ),
        last_row AS (
            SELECT mark_price, index_price, basis
              FROM src
             ORDER BY ts DESC
             LIMIT 1
        ),
        agg AS (
            SELECT
                (SELECT mark_price FROM last_row) AS mark_price,
                (SELECT index_price FROM last_row) AS index_price,
                (SELECT basis FROM last_row) AS basis,
                COUNT(*)::int AS n_base_bars,
                MAX(computed_at) AS silver_max_computed_at
              FROM src
        )
        INSERT INTO gold.basis (
            instrument_id, timeframe, ts, mark_price, index_price, basis,
            n_base_bars, agg_method, computed_at, silver_max_computed_at
        )
        SELECT $1, $4, $2, mark_price, index_price, basis,
               n_base_bars, $5, now(), silver_max_computed_at
          FROM agg
         WHERE n_base_bars > 0
        ON CONFLICT (instrument_id, timeframe, ts) DO UPDATE SET
            mark_price = EXCLUDED.mark_price,
            index_price = EXCLUDED.index_price,
            basis = EXCLUDED.basis,
            n_base_bars = EXCLUDED.n_base_bars,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            silver_max_computed_at = EXCLUDED.silver_max_computed_at
        "#,
    )
    .bind(instrument_id)
    .bind(ts)
    .bind(end)
    .bind(tf.as_str())
    .bind(method)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

async fn recompute_basis_window(
    pool: &PgPool,
    tf: Timeframe,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<u64> {
    let step_ms = tf.duration_ms();
    let method = agg_method_for(tf, "last");
    let from_ms = crate::timeframe::floor_tf_ms(from.timestamp_millis(), tf);
    let sql = format!(
        r#"
        WITH buckets AS (
            SELECT DISTINCT
                   instrument_id,
                   to_timestamp(
                     (floor(extract(epoch from ts) * 1000 / {step})::bigint * {step}) / 1000.0
                   ) AS bucket_ts
              FROM silver.basis_5m
             WHERE ts >= $1 AND ts < $2
        ),
        ranked AS (
            SELECT b.instrument_id, b.bucket_ts,
                   o.mark_price, o.index_price, o.basis, o.computed_at, o.ts,
                   row_number() OVER (PARTITION BY b.instrument_id, b.bucket_ts ORDER BY o.ts DESC) AS rn,
                   COUNT(*) OVER (PARTITION BY b.instrument_id, b.bucket_ts) AS n_base_bars,
                   MAX(o.computed_at) OVER (PARTITION BY b.instrument_id, b.bucket_ts) AS silver_max_computed_at
              FROM buckets b
              JOIN silver.basis_5m o
                ON o.instrument_id = b.instrument_id
               AND o.ts >= b.bucket_ts
               AND o.ts < b.bucket_ts + make_interval(secs => {secs})
        )
        INSERT INTO gold.basis (
            instrument_id, timeframe, ts, mark_price, index_price, basis,
            n_base_bars, agg_method, computed_at, silver_max_computed_at
        )
        SELECT instrument_id, $3, bucket_ts, mark_price, index_price, basis,
               n_base_bars::int, $4, now(), silver_max_computed_at
          FROM ranked
         WHERE rn = 1
           AND n_base_bars > 0
           AND bucket_ts >= $5
           AND bucket_ts < $2
        ON CONFLICT (instrument_id, timeframe, ts) DO UPDATE SET
            mark_price = EXCLUDED.mark_price,
            index_price = EXCLUDED.index_price,
            basis = EXCLUDED.basis,
            n_base_bars = EXCLUDED.n_base_bars,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            silver_max_computed_at = EXCLUDED.silver_max_computed_at
        "#,
        step = step_ms,
        secs = step_ms / 1000
    );
    let r = sqlx::query(&sql)
        .bind(from)
        .bind(to)
        .bind(tf.as_str())
        .bind(method)
        .bind(crate::timeframe::ms_to_utc(from_ms))
        .execute(pool)
        .await?;
    Ok(r.rows_affected())
}

async fn recompute_cvd(
    pool: &PgPool,
    instrument_id: i32,
    tf: Timeframe,
    ts: DateTime<Utc>,
) -> Result<bool> {
    let end = bucket_end(ts, tf);
    let method = agg_method_for(tf, "sum");
    let r = sqlx::query(
        r#"
        WITH src AS (
            SELECT buy_qty, sell_qty, delta, computed_at
              FROM silver.cvd_5m
             WHERE instrument_id = $1 AND ts >= $2 AND ts < $3
        ),
        agg AS (
            SELECT
                SUM(buy_qty) AS buy_qty,
                SUM(sell_qty) AS sell_qty,
                SUM(delta) AS delta,
                COUNT(*)::int AS n_base_bars,
                MAX(computed_at) AS silver_max_computed_at
              FROM src
        )
        INSERT INTO gold.cvd (
            instrument_id, timeframe, ts, buy_qty, sell_qty, delta,
            n_base_bars, agg_method, computed_at, silver_max_computed_at
        )
        SELECT $1, $4, $2, buy_qty, sell_qty, delta,
               n_base_bars, $5, now(), silver_max_computed_at
          FROM agg
         WHERE n_base_bars > 0
        ON CONFLICT (instrument_id, timeframe, ts) DO UPDATE SET
            buy_qty = EXCLUDED.buy_qty,
            sell_qty = EXCLUDED.sell_qty,
            delta = EXCLUDED.delta,
            n_base_bars = EXCLUDED.n_base_bars,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            silver_max_computed_at = EXCLUDED.silver_max_computed_at
        "#,
    )
    .bind(instrument_id)
    .bind(ts)
    .bind(end)
    .bind(tf.as_str())
    .bind(method)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

async fn recompute_cvd_window(
    pool: &PgPool,
    tf: Timeframe,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<u64> {
    let step_ms = tf.duration_ms();
    let method = agg_method_for(tf, "sum");
    let from_ms = crate::timeframe::floor_tf_ms(from.timestamp_millis(), tf);
    let sql = format!(
        r#"
        WITH buckets AS (
            SELECT DISTINCT
                   instrument_id,
                   to_timestamp(
                     (floor(extract(epoch from ts) * 1000 / {step})::bigint * {step}) / 1000.0
                   ) AS bucket_ts
              FROM silver.cvd_5m
             WHERE ts >= $1 AND ts < $2
        ),
        src AS (
            SELECT b.instrument_id, b.bucket_ts,
                   o.buy_qty, o.sell_qty, o.delta, o.computed_at
              FROM buckets b
              JOIN silver.cvd_5m o
                ON o.instrument_id = b.instrument_id
               AND o.ts >= b.bucket_ts
               AND o.ts < b.bucket_ts + make_interval(secs => {secs})
        ),
        agg AS (
            SELECT instrument_id, bucket_ts,
                   SUM(buy_qty) AS buy_qty,
                   SUM(sell_qty) AS sell_qty,
                   SUM(delta) AS delta,
                   COUNT(*)::int AS n_base_bars,
                   MAX(computed_at) AS silver_max_computed_at
              FROM src
             GROUP BY instrument_id, bucket_ts
        )
        INSERT INTO gold.cvd (
            instrument_id, timeframe, ts, buy_qty, sell_qty, delta,
            n_base_bars, agg_method, computed_at, silver_max_computed_at
        )
        SELECT instrument_id, $3, bucket_ts, buy_qty, sell_qty, delta,
               n_base_bars, $4, now(), silver_max_computed_at
          FROM agg
         WHERE n_base_bars > 0
           AND bucket_ts >= $5
           AND bucket_ts < $2
        ON CONFLICT (instrument_id, timeframe, ts) DO UPDATE SET
            buy_qty = EXCLUDED.buy_qty,
            sell_qty = EXCLUDED.sell_qty,
            delta = EXCLUDED.delta,
            n_base_bars = EXCLUDED.n_base_bars,
            agg_method = EXCLUDED.agg_method,
            computed_at = now(),
            silver_max_computed_at = EXCLUDED.silver_max_computed_at
        "#,
        step = step_ms,
        secs = step_ms / 1000
    );
    let r = sqlx::query(&sql)
        .bind(from)
        .bind(to)
        .bind(tf.as_str())
        .bind(method)
        .bind(crate::timeframe::ms_to_utc(from_ms))
        .execute(pool)
        .await?;
    Ok(r.rows_affected())
}

#[allow(dead_code)]
fn _tf_5m_ms() -> i64 {
    TF_5M_MS
}
