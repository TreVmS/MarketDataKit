use crate::metrics::{compute_features, BarRow};
use crate::timeframe::{floor_tf_ms, Timeframe};
use anyhow::Result;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sqlx::{PgPool, QueryBuilder, Row};
use std::collections::{HashMap, HashSet};
use std::time::Instant;
use tracing::info;

pub use crate::metrics::LOOKBACK_BARS;

struct RawBarRow {
    instrument_id: i32,
    ts: DateTime<Utc>,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
    turnover: f64,
    oi: Option<f64>,
    oi_usdt: Option<f64>,
    funding: Option<f64>,
    basis: Option<f64>,
    cvd_delta: Option<f64>,
    buy_qty: Option<f64>,
    sell_qty: Option<f64>,
    gold_computed_at: Option<DateTime<Utc>>,
}

pub async fn recompute_key(
    pool: &PgPool,
    instrument_id: i32,
    timeframe: &str,
    ts: DateTime<Utc>,
) -> Result<bool> {
    let written = recompute_bar(pool, timeframe, ts, &[instrument_id]).await?;
    Ok(written.contains(&instrument_id))
}

/// Live path: one gold lookback + one upsert for every instrument on the same bar.
/// Returns instrument ids that were written (gold ohlcv present at `ts`).
pub async fn recompute_bar(
    pool: &PgPool,
    timeframe: &str,
    ts: DateTime<Utc>,
    instrument_ids: &[i32],
) -> Result<HashSet<i32>> {
    let mut written = HashSet::new();
    if instrument_ids.is_empty() {
        return Ok(written);
    }
    let Some(tf) = Timeframe::parse(timeframe) else {
        return Ok(written);
    };
    let t0 = Instant::now();
    let mut by_id = load_lookback_many(pool, timeframe, ts, instrument_ids).await?;
    attach_funding_settle_many(pool, tf, ts, &mut by_id).await?;

    let mut rows: Vec<(
        i32,
        serde_json::Map<String, serde_json::Value>,
        Option<DateTime<Utc>>,
        i32,
        i32,
    )> = Vec::new();
    for id in instrument_ids {
        let Some(bars) = by_id.get(id) else {
            continue;
        };
        if bars.last().map(|b| b.ts) != Some(ts) {
            continue;
        }
        let set = compute_features(bars);
        let gold_max = max_gold_computed_at(bars);
        rows.push((*id, set.features, gold_max, set.n_ready, set.n_total));
    }
    if rows.is_empty() {
        return Ok(written);
    }
    upsert_features(pool, timeframe, ts, &rows).await?;
    written.extend(rows.iter().map(|r| r.0));
    info!(
        timeframe,
        %ts,
        n = written.len(),
        elapsed_ms = t0.elapsed().as_millis() as u64,
        "platinum bar recomputed"
    );
    Ok(written)
}

pub async fn recompute_window(
    pool: &PgPool,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<u64> {
    let mut total = 0u64;
    for tf in Timeframe::ALL {
        total += recompute_tf_window(pool, tf, from, to).await?;
    }
    Ok(total)
}

async fn recompute_tf_window(
    pool: &PgPool,
    tf: Timeframe,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<u64> {
    let tf_str = tf.as_str();
    let lookback = ChronoDuration::milliseconds(tf.duration_ms() * LOOKBACK_BARS);
    let load_from = from - lookback;

    let instruments: Vec<i32> = sqlx::query_scalar(
        r#"
        SELECT DISTINCT instrument_id
          FROM gold.ohlcv
         WHERE timeframe = $1 AND ts >= $2 AND ts < $3
         ORDER BY instrument_id
        "#,
    )
    .bind(tf_str)
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await?;

    let mut written = 0u64;
    for instrument_id in instruments {
        let mut bars =
            load_bars_range(pool, instrument_id, tf_str, Some(load_from), Some(to), 0).await?;
        if bars.is_empty() {
            continue;
        }
        attach_funding_settle_batch(pool, instrument_id, tf, &mut bars).await?;

        for i in 0..bars.len() {
            let ts = bars[i].ts;
            if ts < from || ts >= to {
                continue;
            }
            let start = i.saturating_sub(LOOKBACK_BARS as usize - 1);
            let window = &bars[start..=i];
            let set = compute_features(window);
            let gold_max = max_gold_computed_at(window);
            let r = sqlx::query(
                r#"
                INSERT INTO platinum.features (
                    instrument_id, timeframe, ts, features, computed_at, gold_max_computed_at,
                    n_ready, n_total
                )
                VALUES ($1, $2, $3, $4, now(), $5, $6, $7)
                ON CONFLICT (instrument_id, timeframe, ts) DO UPDATE SET
                    features = EXCLUDED.features,
                    computed_at = now(),
                    gold_max_computed_at = EXCLUDED.gold_max_computed_at,
                    n_ready = EXCLUDED.n_ready,
                    n_total = EXCLUDED.n_total
                "#,
            )
            .bind(instrument_id)
            .bind(tf_str)
            .bind(ts)
            .bind(sqlx::types::Json(set.features))
            .bind(gold_max)
            .bind(set.n_ready)
            .bind(set.n_total)
            .execute(pool)
            .await?;
            written += r.rows_affected();
        }
    }
    Ok(written)
}

/// Newest `limit` gold bars (OHLCV + OI/funding/basis/CVD), ascending by ts.
/// Used by the on-demand `/metrics/*` API so history works before LOOKBACK_BARS
/// of platinum storage exists.
///
/// Excludes the still-open timeframe bucket: live OHLCV often exists before
/// OI/funding/CVD catch up, which zeroed oi_delta / funding_zscore / cvd on
/// `/metrics/latest` and broke Monte Carlo joins on the newest ts.
pub async fn load_recent_bars(
    pool: &PgPool,
    instrument_id: i32,
    timeframe: &str,
    limit: i64,
) -> Result<Vec<BarRow>> {
    let to = match Timeframe::parse(timeframe) {
        Some(tf) => {
            let open_ms = floor_tf_ms(Utc::now().timestamp_millis(), tf);
            DateTime::from_timestamp_millis(open_ms - 1).unwrap_or_else(Utc::now)
        }
        None => Utc::now(),
    };
    let mut bars =
        load_bars_range(pool, instrument_id, timeframe, None, Some(to), limit.max(1)).await?;
    if let Some(tf) = Timeframe::parse(timeframe) {
        attach_funding_settle_batch(pool, instrument_id, tf, &mut bars).await?;
    }
    Ok(bars)
}

async fn load_bars_range(
    pool: &PgPool,
    instrument_id: i32,
    timeframe: &str,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    tail_limit: i64,
) -> Result<Vec<BarRow>> {
    let rows: Vec<RawBarRow> = if tail_limit > 0 {
        sqlx::query_as::<_, RawBarRow>(
            r#"
            SELECT o.instrument_id, o.ts, o.open, o.high, o.low, o.close, o.volume, o.turnover,
                   oi.open_interest AS oi,
                   oi.open_interest_value AS oi_usdt,
                   fp.funding_rate AS funding,
                   b.basis,
                   c.delta AS cvd_delta,
                   c.buy_qty,
                   c.sell_qty,
                   GREATEST(
                       o.computed_at,
                       COALESCE(oi.computed_at, o.computed_at),
                       COALESCE(fp.computed_at, o.computed_at),
                       COALESCE(b.computed_at, o.computed_at),
                       COALESCE(c.computed_at, o.computed_at)
                   ) AS gold_computed_at
              FROM gold.ohlcv o
              LEFT JOIN gold.oi oi
                ON oi.instrument_id = o.instrument_id
               AND oi.timeframe = o.timeframe AND oi.ts = o.ts
              LEFT JOIN gold.funding_pred fp
                ON fp.instrument_id = o.instrument_id
               AND fp.timeframe = o.timeframe AND fp.ts = o.ts
              LEFT JOIN gold.basis b
                ON b.instrument_id = o.instrument_id
               AND b.timeframe = o.timeframe AND b.ts = o.ts
              LEFT JOIN gold.cvd c
                ON c.instrument_id = o.instrument_id
               AND c.timeframe = o.timeframe AND c.ts = o.ts
             WHERE o.instrument_id = $1 AND o.timeframe = $2 AND o.ts <= $3
             ORDER BY o.ts DESC
             LIMIT $4
            "#,
        )
        .bind(instrument_id)
        .bind(timeframe)
        .bind(to.unwrap_or_else(Utc::now))
        .bind(tail_limit)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as::<_, RawBarRow>(
            r#"
            SELECT o.instrument_id, o.ts, o.open, o.high, o.low, o.close, o.volume, o.turnover,
                   oi.open_interest AS oi,
                   oi.open_interest_value AS oi_usdt,
                   fp.funding_rate AS funding,
                   b.basis,
                   c.delta AS cvd_delta,
                   c.buy_qty,
                   c.sell_qty,
                   GREATEST(
                       o.computed_at,
                       COALESCE(oi.computed_at, o.computed_at),
                       COALESCE(fp.computed_at, o.computed_at),
                       COALESCE(b.computed_at, o.computed_at),
                       COALESCE(c.computed_at, o.computed_at)
                   ) AS gold_computed_at
              FROM gold.ohlcv o
              LEFT JOIN gold.oi oi
                ON oi.instrument_id = o.instrument_id
               AND oi.timeframe = o.timeframe AND oi.ts = o.ts
              LEFT JOIN gold.funding_pred fp
                ON fp.instrument_id = o.instrument_id
               AND fp.timeframe = o.timeframe AND fp.ts = o.ts
              LEFT JOIN gold.basis b
                ON b.instrument_id = o.instrument_id
               AND b.timeframe = o.timeframe AND b.ts = o.ts
              LEFT JOIN gold.cvd c
                ON c.instrument_id = o.instrument_id
               AND c.timeframe = o.timeframe AND c.ts = o.ts
             WHERE o.instrument_id = $1 AND o.timeframe = $2
               AND o.ts >= $3 AND o.ts < $4
             ORDER BY o.ts ASC
            "#,
        )
        .bind(instrument_id)
        .bind(timeframe)
        .bind(from.unwrap_or_else(|| DateTime::<Utc>::MIN_UTC))
        .bind(to.unwrap_or_else(Utc::now))
        .fetch_all(pool)
        .await?
    };

    let mut bars: Vec<BarRow> = rows.into_iter().map(bar_from_raw).collect();
    if tail_limit > 0 {
        bars.sort_by_key(|b| b.ts);
        trim_incomplete_gold_tail(&mut bars);
    }
    Ok(bars)
}

/// Drop newest bars where OHLCV arrived before CVD/funding. Those stubs zero
/// out flow metrics on `/metrics/latest` even after the candle is "closed".
fn trim_incomplete_gold_tail(bars: &mut Vec<BarRow>) {
    let series_has_aux = bars
        .iter()
        .any(|b| b.cvd_delta.is_some() || b.funding.is_some());
    if !series_has_aux {
        return;
    }
    while bars.len() > 1 {
        let last = bars.last().expect("len > 1");
        if last.cvd_delta.is_none() && last.funding.is_none() {
            bars.pop();
        } else {
            break;
        }
    }
}

fn bar_from_raw(r: RawBarRow) -> BarRow {
    BarRow {
        ts: r.ts,
        open: r.open,
        high: r.high,
        low: r.low,
        close: r.close,
        volume: r.volume,
        turnover: r.turnover,
        oi: r.oi,
        oi_usdt: r.oi_usdt,
        funding: r.funding,
        basis: r.basis,
        cvd_delta: r.cvd_delta,
        buy_qty: r.buy_qty,
        sell_qty: r.sell_qty,
        funding_settle: None,
        gold_computed_at: r.gold_computed_at,
    }
}

async fn load_lookback_many(
    pool: &PgPool,
    timeframe: &str,
    ts: DateTime<Utc>,
    instrument_ids: &[i32],
) -> Result<HashMap<i32, Vec<BarRow>>> {
    let rows: Vec<RawBarRow> = sqlx::query_as(
        r#"
        SELECT instrument_id, ts, open, high, low, close, volume, turnover,
               oi, oi_usdt, funding, basis, cvd_delta, buy_qty, sell_qty, gold_computed_at
          FROM (
            SELECT o.instrument_id, o.ts, o.open, o.high, o.low, o.close, o.volume, o.turnover,
                   oi.open_interest AS oi,
                   oi.open_interest_value AS oi_usdt,
                   fp.funding_rate AS funding,
                   b.basis,
                   c.delta AS cvd_delta,
                   c.buy_qty,
                   c.sell_qty,
                   GREATEST(
                       o.computed_at,
                       COALESCE(oi.computed_at, o.computed_at),
                       COALESCE(fp.computed_at, o.computed_at),
                       COALESCE(b.computed_at, o.computed_at),
                       COALESCE(c.computed_at, o.computed_at)
                   ) AS gold_computed_at,
                   ROW_NUMBER() OVER (
                       PARTITION BY o.instrument_id ORDER BY o.ts DESC
                   ) AS rn
              FROM gold.ohlcv o
              LEFT JOIN gold.oi oi
                ON oi.instrument_id = o.instrument_id
               AND oi.timeframe = o.timeframe AND oi.ts = o.ts
              LEFT JOIN gold.funding_pred fp
                ON fp.instrument_id = o.instrument_id
               AND fp.timeframe = o.timeframe AND fp.ts = o.ts
              LEFT JOIN gold.basis b
                ON b.instrument_id = o.instrument_id
               AND b.timeframe = o.timeframe AND b.ts = o.ts
              LEFT JOIN gold.cvd c
                ON c.instrument_id = o.instrument_id
               AND c.timeframe = o.timeframe AND c.ts = o.ts
             WHERE o.timeframe = $1
               AND o.ts <= $2
               AND o.instrument_id = ANY($3)
          ) ranked
         WHERE rn <= $4
         ORDER BY instrument_id, ts
        "#,
    )
    .bind(timeframe)
    .bind(ts)
    .bind(instrument_ids)
    .bind(LOOKBACK_BARS)
    .fetch_all(pool)
    .await?;

    let mut by_id: HashMap<i32, Vec<BarRow>> = HashMap::new();
    for r in rows {
        by_id
            .entry(r.instrument_id)
            .or_default()
            .push(bar_from_raw(r));
    }
    Ok(by_id)
}

async fn attach_funding_settle_many(
    pool: &PgPool,
    tf: Timeframe,
    ts: DateTime<Utc>,
    by_id: &mut HashMap<i32, Vec<BarRow>>,
) -> Result<()> {
    if by_id.is_empty() {
        return Ok(());
    }
    let ids: Vec<i32> = by_id.keys().copied().collect();
    let bar_end = ts + ChronoDuration::milliseconds(tf.duration_ms());
    let rows = sqlx::query(
        r#"
        SELECT DISTINCT ON (instrument_id) instrument_id, funding_rate
          FROM silver.funding
         WHERE instrument_id = ANY($1) AND ts <= $2
         ORDER BY instrument_id, ts DESC
        "#,
    )
    .bind(&ids)
    .bind(bar_end)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let id: i32 = row.get("instrument_id");
        let rate: f64 = row.get("funding_rate");
        if let Some(bars) = by_id.get_mut(&id) {
            if let Some(last) = bars.last_mut() {
                last.funding_settle = Some(rate);
            }
        }
    }
    Ok(())
}

async fn upsert_features(
    pool: &PgPool,
    timeframe: &str,
    ts: DateTime<Utc>,
    rows: &[(
        i32,
        serde_json::Map<String, serde_json::Value>,
        Option<DateTime<Utc>>,
        i32,
        i32,
    )],
) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut qb = QueryBuilder::new(
        r#"
        INSERT INTO platinum.features (
            instrument_id, timeframe, ts, features, computed_at, gold_max_computed_at,
            n_ready, n_total
        )
        "#,
    );
    qb.push_values(rows, |mut b, row| {
        b.push_bind(row.0)
            .push_bind(timeframe)
            .push_bind(ts)
            .push_bind(sqlx::types::Json(row.1.clone()))
            .push_bind(Utc::now())
            .push_bind(row.2)
            .push_bind(row.3)
            .push_bind(row.4);
    });
    qb.push(
        r#"
        ON CONFLICT (instrument_id, timeframe, ts) DO UPDATE SET
            features = EXCLUDED.features,
            computed_at = now(),
            gold_max_computed_at = EXCLUDED.gold_max_computed_at,
            n_ready = EXCLUDED.n_ready,
            n_total = EXCLUDED.n_total
        "#,
    );
    qb.build().execute(pool).await?;
    Ok(())
}

async fn attach_funding_settle_batch(
    pool: &PgPool,
    instrument_id: i32,
    tf: Timeframe,
    bars: &mut [BarRow],
) -> Result<()> {
    if bars.is_empty() {
        return Ok(());
    }
    // Resolve only actual settlements observed by each bar end, preserving no-observation as NULL.
    // The local HTTP and stored-feature paths use this same bounded, ordered query.
    let ends: Vec<DateTime<Utc>> = bars
        .iter()
        .map(|b| b.ts + ChronoDuration::milliseconds(tf.duration_ms()))
        .collect();
    let rates:Vec<Option<f64>>=sqlx::query_scalar(
        "SELECT f.funding_rate FROM unnest($2::timestamptz[]) WITH ORDINALITY AS b(stop_ts,idx)
         LEFT JOIN LATERAL (SELECT funding_rate FROM silver.funding
         WHERE instrument_id=$1 AND ts<=b.stop_ts ORDER BY ts DESC LIMIT 1) f ON TRUE ORDER BY b.idx"
    ).bind(instrument_id).bind(&ends).fetch_all(pool).await?;
    anyhow::ensure!(
        bars.len() == rates.len(),
        "settlement association count mismatch"
    );
    for (bar, rate) in bars.iter_mut().zip(rates) {
        bar.funding_settle = rate;
    }
    Ok(())
}

fn max_gold_computed_at(bars: &[BarRow]) -> Option<DateTime<Utc>> {
    bars.iter().filter_map(|b| b.gold_computed_at).max()
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for RawBarRow {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            instrument_id: row.get("instrument_id"),
            ts: row.get("ts"),
            open: row.get("open"),
            high: row.get("high"),
            low: row.get("low"),
            close: row.get("close"),
            volume: row.get("volume"),
            turnover: row.get("turnover"),
            oi: row.get("oi"),
            oi_usdt: row.get("oi_usdt"),
            funding: row.get("funding"),
            basis: row.get("basis"),
            cvd_delta: row.get("cvd_delta"),
            buy_qty: row.get("buy_qty"),
            sell_qty: row.get("sell_qty"),
            gold_computed_at: row.get("gold_computed_at"),
        })
    }
}
