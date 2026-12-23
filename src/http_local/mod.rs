//! Original read-only instrument and metric routes, mounted on a disposable fixture database.
//! This is not the hosted product API. It contains no production credential/authentication flow.
mod error;
mod instruments;
mod metrics;
mod resolve;
use anyhow::{bail, Result};
use axum::Router;
use sqlx::{
    postgres::{PgConnectOptions, PgPoolOptions, PgSslMode},
    PgPool,
};
use std::path::Path;
#[derive(Clone)]
pub(super) struct FixtureState {
    pool: PgPool,
}
pub async fn fixture_router(socket_dir: &Path) -> Result<Router> {
    let path = socket_dir.canonicalize()?;
    if std::fs::read_to_string(path.join("MARKETDATAKIT_DISPOSABLE_SOCKET"))?.trim()
        != "synthetic fixtures only"
    {
        bail!("refusing unmarked Unix socket directory")
    }
    let opts = PgConnectOptions::new()
        .socket(&path)
        .port(55439)
        .username("fixture_owner")
        .database("marketdatakit_synthetic")
        .ssl_mode(PgSslMode::Disable);
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET default_transaction_read_only = on")
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect_with(opts)
        .await?;
    let (marker,readonly):(String,String)=sqlx::query_as("SELECT marker,current_setting('default_transaction_read_only') FROM public.marketdatakit_fixture_scope").fetch_one(&pool).await?;
    if marker != "synthetic fixtures only" || readonly != "on" {
        bail!("fixture marker/read-only verification failed")
    }
    Ok(Router::new()
        .merge(instruments::router())
        .merge(metrics::router())
        .with_state(FixtureState { pool }))
}
