//! Rookla server entry point.

use anyhow::{Context, Result};
use rookla_server::config::Config;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    // Logs go to stderr: command-line subcommands print their result (a
    // link, an invite code) on stdout, which callers read as is.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("invite") {
        return invite_command(&args[1..]).await;
    }
    if args.first().map(String::as_str) == Some("reset-password") {
        return reset_password_command(&args[1..]).await;
    }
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
    "usage: rookla-server [keys list | keys rotate [--revoke] | keys revoke <key_id>
       | invite [--uses <n>] [--days <n>]
       | reset-password <username> [--disable-2fa]]";

/// `invite`: creates a registration invite and prints its code. Accounts
/// named in `ROOKLA_ADMINS` can only be registered with one of these,
/// whatever the registration mode.
async fn invite_command(args: &[String]) -> Result<()> {
    let mut uses: Option<i32> = Some(1);
    let mut days: Option<i64> = Some(7);
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let value = it.next().with_context(|| {
            format!(
                "{flag} needs a value
{USAGE}"
            )
        })?;
        let n: i64 = value
            .parse()
            .with_context(|| format!("{flag}: not a number"))?;
        match flag.as_str() {
            "--uses" => uses = (n > 0).then_some(n.clamp(1, 10_000) as i32),
            "--days" => days = (n > 0).then_some(n.min(365)),
            _ => anyhow::bail!("{USAGE}"),
        }
    }
    let config = Config::from_env()?;
    let db = sqlx::PgPool::connect(&config.database_url)
        .await
        .context("connecting to database")?;
    rookla_server::MIGRATOR.run(&db).await?;
    let code = rookla_server::api::admin::new_registration_invite_code()?;
    sqlx::query(
        "INSERT INTO registration_invites (code, expires_at, max_uses)
         VALUES ($1, now() + make_interval(days => $2), $3)",
    )
    .bind(&code)
    .bind(days.map(|d| d as i32))
    .bind(uses)
    .execute(&db)
    .await?;
    println!("{code}");
    eprintln!(
        "invite link: {}/?invite={code} (also registers operators: only give it to people you trust)",
        config.public_url
    );
    Ok(())
}

/// `reset-password`: account recovery for operators who can't log in
/// (forgotten password, lost authenticator). Prints a single-use link
/// (24 h) for setting a new password; `--disable-2fa` also turns off
/// two-factor authentication. Works while the server runs.
async fn reset_password_command(args: &[String]) -> Result<()> {
    let (username, disable_2fa) = match args {
        [name] => (name, false),
        [name, flag] | [flag, name] if flag == "--disable-2fa" => (name, true),
        _ => anyhow::bail!("{USAGE}"),
    };
    let config = Config::from_env()?;
    let db = sqlx::PgPool::connect(&config.database_url)
        .await
        .context("connecting to database")?;
    rookla_server::MIGRATOR.run(&db).await?;
    // A worker id the running server doesn't use, so ids can't collide.
    let ids =
        rookla_server::ids::IdGenerator::new(config.worker_id ^ rookla_proto::id::MAX_WORKER_ID);
    let recovery =
        rookla_server::api::admin::recover_account(&db, &ids, username.trim(), disable_2fa)
            .await
            .map_err(|e| match e.code {
                "not_found" => anyhow::anyhow!("no local account named {username:?}"),
                code => anyhow::anyhow!("{code}: {}", e.message),
            })?;
    println!("{}/?reset={}", config.public_url, recovery.reset.token);
    eprintln!(
        "single-use password reset link for {username}, valid until {}",
        recovery
            .reset
            .expires_at
            .format(&time::format_description::well_known::Rfc3339)?
    );
    if recovery.two_factor_disabled {
        eprintln!("two-factor authentication turned off");
    }
    Ok(())
}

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
