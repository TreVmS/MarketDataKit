use super::error::ApiResult;
use super::FixtureState as AppState;
use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use sqlx::Row;

#[derive(Debug, Serialize)]
pub struct InstrumentOut {
    pub instrument_id: i32,
    pub code: String,
    pub base_coin: String,
    pub quote_coin: String,
    pub settle_coin: String,
    pub category: String,
    pub contract_type: String,
    pub venues: Vec<VenueSymbol>,
    pub status: String,
    pub historical_venues: Vec<VenueSymbol>,
}

#[derive(Debug, Serialize)]
pub struct VenueSymbol {
    pub exchange: String,
    pub native_symbol: String,
    pub symbol_id: i32,
    pub contract_size: f64,
    pub tick_size: Option<f64>,
    pub status: String,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/instruments", get(list_instruments))
        .route("/instruments/{symbol}", get(get_instrument))
}

async fn list_instruments(State(st): State<AppState>) -> ApiResult<Json<Vec<InstrumentOut>>> {
    Ok(Json(load_instruments(&st.pool, None).await?))
}

async fn get_instrument(
    State(st): State<AppState>,
    Path(symbol): Path<String>,
) -> ApiResult<Json<InstrumentOut>> {
    let inst = super::resolve::resolve_instrument(&st.pool, &symbol).await?;
    let mut rows = load_instruments(&st.pool, Some(inst.instrument_id)).await?;
    rows.pop()
        .map(Json)
        .ok_or_else(|| super::error::ApiError::NotFound(format!("instrument '{symbol}' not found")))
}

async fn load_instruments(
    pool: &sqlx::PgPool,
    only_id: Option<i32>,
) -> ApiResult<Vec<InstrumentOut>> {
    let rows = if let Some(id) = only_id {
        sqlx::query(
            r#"
            SELECT i.instrument_id, i.code, i.base_coin, i.quote_coin, i.settle_coin,
                   i.category, i.contract_type,
                   e.code AS exchange, s.native_symbol, s.symbol_id, s.status,
                   COALESCE(s.contract_size, 1) AS contract_size, s.tick_size
              FROM meta.instruments i
              LEFT JOIN meta.instrument_symbols isy ON isy.instrument_id = i.instrument_id
              LEFT JOIN meta.symbols s ON s.symbol_id = isy.symbol_id
              LEFT JOIN meta.exchanges e ON e.exchange_id = s.exchange_id
             WHERE i.instrument_id = $1
             ORDER BY e.code NULLS LAST, s.native_symbol
            "#,
        )
        .bind(id)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query(
            r#"
            SELECT i.instrument_id, i.code, i.base_coin, i.quote_coin, i.settle_coin,
                   i.category, i.contract_type,
                   e.code AS exchange, s.native_symbol, s.symbol_id, s.status,
                   COALESCE(s.contract_size, 1) AS contract_size, s.tick_size
              FROM meta.instruments i
              LEFT JOIN meta.instrument_symbols isy ON isy.instrument_id = i.instrument_id
              LEFT JOIN meta.symbols s ON s.symbol_id = isy.symbol_id
              LEFT JOIN meta.exchanges e ON e.exchange_id = s.exchange_id
             ORDER BY i.code, e.code NULLS LAST, s.native_symbol
            "#,
        )
        .fetch_all(pool)
        .await?
    };

    let mut out: Vec<InstrumentOut> = Vec::new();
    for r in rows {
        let id: i32 = r.get("instrument_id");
        if out.last().map(|x| x.instrument_id) != Some(id) {
            out.push(InstrumentOut {
                instrument_id: id,
                code: r.get("code"),
                base_coin: r.get("base_coin"),
                quote_coin: r.get("quote_coin"),
                settle_coin: r.get("settle_coin"),
                category: r.get("category"),
                contract_type: r.get("contract_type"),
                venues: Vec::new(),
                historical_venues: Vec::new(),
                status: "historical_only".into(),
            });
        }
        let exchange: Option<String> = r.get("exchange");
        let native: Option<String> = r.get("native_symbol");
        let sid: Option<i32> = r.get("symbol_id");
        if let (Some(exchange), Some(native_symbol), Some(symbol_id)) = (exchange, native, sid) {
            out.last_mut().unwrap().venues.push(VenueSymbol {
                exchange,
                native_symbol,
                symbol_id,
                contract_size: r.try_get("contract_size").unwrap_or(1.0),
                tick_size: r.try_get("tick_size").ok(),
                status: r.get("status"),
            });
        }
    }
    for instrument in &mut out {
        let venues = std::mem::take(&mut instrument.venues);
        let (live, historical) = venues.into_iter().partition(|v: &VenueSymbol| {
            matches!(
                v.status.to_ascii_lowercase().as_str(),
                "trading" | "normal" | "online" | "live"
            )
        });
        instrument.venues = live;
        instrument.historical_venues = historical;
        if !instrument.venues.is_empty() {
            instrument.status = "trading".into();
        }
    }
    Ok(out)
}
