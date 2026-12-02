//! Rookla server entry point.

use anyhow::{Context, Result};
use rookla_server::config::Config;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        return command(&args);
    }

    let config = Config::from_env()?;
    let bind_addr = config.bind_addr;
    let state = rookla_server::init(config).await?;
    tracing::info!(
        server_name = %state.config.server_name,
        key_id = %state.key.key_id(),
        "starting Rookla server"
    );

    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .with_context(|| format!("binding {bind_addr}"))?;
    tracing::info!(addr = %bind_addr, "listening");

    let app = rookla_server::routes::router(state)
        .into_make_service_with_connect_info::<std::net::SocketAddr>();
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

const USAGE: &str =
    "usage: rookla-server [keys list | keys rotate [--revoke] | keys revoke <key_id>]";

/// Offline maintenance commands. They work on `ROOKLA_DATA_DIR`; stop the
/// server first and start it again afterwards.
fn command(args: &[String]) -> Result<()> {
    use rookla_server::keys;
    let dir = rookla_server::config::data_dir_from_env();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["keys", "list"] => {
            let (current, retired) = keys::list(&dir)?;
            println!("current  {current}");
            for r in retired {
                println!("retired  {}  (at {})", r.key_id, r.retired_at);
            }
        }
        ["keys", "rotate", rest @ ..] if rest.is_empty() || rest == ["--revoke"] => {
            let revoke = !rest.is_empty();
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            let (old, new) = keys::rotate(&dir, revoke, now)?;
            println!("new signing key {new}");
            if revoke {
                println!("revoked {old}: certificates it signed no longer verify");
            } else {
                println!("retired {old}: it stays published for existing device certificates");
            }
            println!("restart the server; it re-certifies all devices with the new key");
        }
        ["keys", "revoke", key_id] => {
            keys::revoke(&dir, key_id)?;
            println!("revoked {key_id}; restart the server");
        }
        ["--help" | "-h" | "help"] => println!("{USAGE}"),
        _ => anyhow::bail!("{USAGE}"),
    }
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("shutting down");
}
