//! Market-only fixture routes. The sole possible bind address is loopback on a fresh port.
use anyhow::{bail, Result};
use std::io::{self, Write};
use std::net::Ipv4Addr;
use std::path::Path;
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 1 {
        bail!("usage: fixture_api PRIVATE_DISPOSABLE_SOCKET_DIR (see scripts/verify_postgres.py)");
    }
    let app = marketdatakit::http_local::fixture_router(Path::new(&args[0])).await?;
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    println!(
        "{}",
        serde_json::json!({"loopback_port":listener.local_addr()?.port(),"mode":"synthetic-read-only"})
    );
    io::stdout().flush()?;
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
