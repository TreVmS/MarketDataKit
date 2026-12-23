//! Bounded integration demo. Accepts only the marked, disposable UNIX-socket cluster created by the public verifier.
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use marketdatakit::{gold, platinum, silver};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use std::path::PathBuf;
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 1 {
        bail!("usage: pg_pipeline PRIVATE_LOCAL_SOCKET_DIR (use scripts/verify_postgres.py)");
    }
    let path = PathBuf::from(&args[0]).canonicalize()?;
    if std::fs::read_to_string(path.join("MARKETDATAKIT_DISPOSABLE_SOCKET"))?.trim()
        != "synthetic fixtures only"
    {
        bail!("refusing unmarked Unix socket directory");
    }
    let opts = PgConnectOptions::new()
        .socket(&path)
        .port(55439)
        .username("fixture_owner")
        .database("marketdatakit_synthetic")
        .ssl_mode(PgSslMode::Disable);
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(opts)
        .await?;
    let scope: String = sqlx::query_scalar("SELECT marker FROM public.marketdatakit_fixture_scope")
        .fetch_one(&pool)
        .await?;
    if scope != "synthetic fixtures only" {
        bail!("refusing an unmarked database");
    }
    let from = DateTime::<Utc>::from_timestamp(946857600, 0).unwrap();
    let to = DateTime::<Utc>::from_timestamp(946857600 + 144 * 300, 0).unwrap();
    let mut counts = serde_json::Map::new();
    for stream in silver::ALL_SILVER_STREAMS {
        let n = silver::recompute_window(&pool, stream, from, to)
            .await
            .with_context(|| format!("silver {stream}"))?;
        counts.insert(format!("silver:{stream}"), json!(n));
    }
    for stream in gold::ALL_GOLD_STREAMS {
        let n = gold::recompute_window(&pool, stream, from, to)
            .await
            .with_context(|| format!("gold {stream}"))?;
        counts.insert(format!("gold:{stream}"), json!(n));
    }
    let p = platinum::recompute_window(&pool, from, to)
        .await
        .context("feature recomputation")?;
    println!(
        "{}",
        json!({"source":"synthetic","stages":counts,"feature_windows":p})
    );
    pool.close().await;
    Ok(())
}
