//! WebSocket gateway delivering real-time events.
//!
//! See [`opencom_proto::gateway`] for the protocol. Each connection:
//! 1. waits up to [`IDENTIFY_TIMEOUT`] for an `identify` op with a valid
//!    access token,
//! 2. subscribes to the event bus *before* loading the initial state, so no
//!    event between snapshot and stream is lost,
//! 3. sends `READY`, then forwards events for its topics,
//! 4. closes if heartbeats stop or the connection lags behind the bus.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{
    close_code, CloseFrame, Message as WsMessage, Utf8Bytes, WebSocket, WebSocketUpgrade,
};
use axum::extract::State;
use axum::response::Response;
use opencom_proto::gateway::{ClientOp, ServerEvent};
use opencom_proto::Snowflake;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{interval_at, timeout, Instant};

use crate::api::{load_guild_detail, load_user, users::list_dms};
use crate::events::Topic;
use crate::state::{db_id, sf, AppState};

const IDENTIFY_TIMEOUT: Duration = Duration::from_secs(10);
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
/// Connections without a heartbeat for this long are closed.
const HEARTBEAT_GRACE: Duration = Duration::from_secs(45);
const MAX_CLIENT_MESSAGE: usize = 16 * 1024;

/// Close codes in the application range (4000-4999).
pub mod codes {
    pub const UNKNOWN_ERROR: u16 = 4000;
    pub const DECODE_ERROR: u16 = 4001;
    pub const NOT_AUTHENTICATED: u16 = 4003;
    pub const AUTHENTICATION_FAILED: u16 = 4004;
    pub const SESSION_TIMEOUT: u16 = 4009;
    /// The client fell behind; it should reconnect and resync.
    pub const RESYNC: u16 = 4010;
}

pub async fn upgrade(State(state): State<Arc<AppState>>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(MAX_CLIENT_MESSAGE)
        .on_upgrade(move |socket| async move {
            if let Err(err) = run(state, socket).await {
                tracing::debug!(error = %err, "gateway connection ended with error");
            }
        })
}

async fn close(socket: &mut WebSocket, code: u16, reason: &'static str) {
    let _ = socket
        .send(WsMessage::Close(Some(CloseFrame {
            code,
            reason: Utf8Bytes::from_static(reason),
        })))
        .await;
}

async fn send_event(socket: &mut WebSocket, event: &ServerEvent) -> anyhow::Result<()> {
    let json = serde_json::to_string(event)?;
    socket.send(WsMessage::Text(json.into())).await?;
    Ok(())
}

fn parse_op(msg: &WsMessage) -> Option<ClientOp> {
    match msg {
        WsMessage::Text(text) => serde_json::from_str(text.as_str()).ok(),
        _ => None,
    }
}

async fn run(state: Arc<AppState>, mut socket: WebSocket) -> anyhow::Result<()> {
    // 1. Identify.
    let first = match timeout(IDENTIFY_TIMEOUT, socket.recv()).await {
        Ok(Some(Ok(msg))) => msg,
        Ok(_) => return Ok(()),
        Err(_) => {
            close(&mut socket, codes::NOT_AUTHENTICATED, "identify timeout").await;
            return Ok(());
        }
    };
    let Some(ClientOp::Identify { token }) = parse_op(&first) else {
        close(&mut socket, codes::NOT_AUTHENTICATED, "expected identify").await;
        return Ok(());
    };
    let Some(user_id) = state.tokens.verify_access(&token) else {
        close(&mut socket, codes::AUTHENTICATION_FAILED, "invalid token").await;
        return Ok(());
    };

    // 2. Subscribe first, then snapshot.
    let mut events = state.bus.subscribe();
    let (ready, mut topics) = match build_ready(&state, user_id).await {
        Ok(r) => r,
        Err(_) => {
            close(&mut socket, codes::UNKNOWN_ERROR, "failed to load state").await;
            return Ok(());
        }
    };
    send_event(&mut socket, &ready).await?;
    tracing::debug!(%user_id, "gateway session ready");

    // 3. Event loop.
    let mut last_heartbeat = Instant::now();
    let mut check = interval_at(Instant::now() + HEARTBEAT_GRACE, Duration::from_secs(5));
    loop {
        tokio::select! {
            incoming = socket.recv() => {
                let Some(Ok(msg)) = incoming else { break };
                match msg {
                    WsMessage::Close(_) => break,
                    WsMessage::Ping(_) | WsMessage::Pong(_) => {}
                    other => match parse_op(&other) {
                        Some(ClientOp::Heartbeat) => {
                            last_heartbeat = Instant::now();
                            send_event(&mut socket, &ServerEvent::HeartbeatAck).await?;
                        }
                        Some(ClientOp::Identify { .. }) => {} // already identified
                        None => {
                            close(&mut socket, codes::DECODE_ERROR, "invalid payload").await;
                            break;
                        }
                    },
                }
            }
            received = events.recv() => {
                let envelope = match received {
                    Ok(e) => e,
                    Err(RecvError::Lagged(_)) => {
                        close(&mut socket, codes::RESYNC, "lagging, reconnect").await;
                        break;
                    }
                    Err(RecvError::Closed) => {
                        close(&mut socket, close_code::AWAY, "server shutting down").await;
                        break;
                    }
                };
                if !topics.contains(&envelope.topic) {
                    continue;
                }
                update_subscriptions(&mut topics, user_id, &envelope.event);
                socket.send(WsMessage::Text(envelope.json.clone().into())).await?;
            }
            _ = check.tick() => {
                if last_heartbeat.elapsed() > HEARTBEAT_GRACE {
                    close(&mut socket, codes::SESSION_TIMEOUT, "heartbeat timeout").await;
                    break;
                }
            }
        }
    }
    Ok(())
}

/// Keeps guild subscriptions in sync with membership changes.
fn update_subscriptions(topics: &mut HashSet<Topic>, me: Snowflake, event: &ServerEvent) {
    match event {
        ServerEvent::GuildCreate(detail) => {
            topics.insert(Topic::Guild(detail.guild.id));
        }
        ServerEvent::GuildDelete { id } => {
            topics.remove(&Topic::Guild(*id));
        }
        ServerEvent::MemberRemove { guild_id, user_id } if *user_id == me => {
            topics.remove(&Topic::Guild(*guild_id));
        }
        _ => {}
    }
}

async fn build_ready(
    state: &AppState,
    user_id: Snowflake,
) -> anyhow::Result<(ServerEvent, HashSet<Topic>)> {
    let user = load_user(state, user_id)
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    let guild_ids: Vec<i64> =
        sqlx::query_scalar("SELECT guild_id FROM members WHERE user_id = $1 ORDER BY joined_at")
            .bind(db_id(user_id))
            .fetch_all(&state.db)
            .await?;

    let mut topics = HashSet::from([Topic::User(user_id)]);
    let mut guilds = Vec::with_capacity(guild_ids.len());
    for id in guild_ids {
        let id = sf(id);
        topics.insert(Topic::Guild(id));
        guilds.push(
            load_guild_detail(state, id, user_id)
                .await
                .map_err(|e| anyhow::anyhow!(e.message))?,
        );
    }
    let dm_channels = list_dms(state, user_id)
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;

    Ok((
        ServerEvent::Ready {
            user,
            guilds,
            dm_channels,
            heartbeat_interval_ms: HEARTBEAT_INTERVAL.as_millis() as u64,
        },
        topics,
    ))
}
