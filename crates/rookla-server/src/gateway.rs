//! WebSocket gateway delivering real-time events.
//!
//! See [`rookla_proto::gateway`] for the protocol. Each connection:
//! 1. waits up to [`IDENTIFY_TIMEOUT`] for an `identify` op with a valid
//!    access token,
//! 2. subscribes to the event bus *before* loading the initial state, so no
//!    event between snapshot and stream is lost,
//! 3. sends `READY`, then forwards events for its topics,
//! 4. closes if heartbeats stop or its event queue overflows.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{
    close_code, CloseFrame, Message as WsMessage, Utf8Bytes, WebSocket, WebSocketUpgrade,
};
use axum::extract::State;
use axum::response::Response;
use rookla_proto::api::{Channel, ChannelKind};
use rookla_proto::gateway::{ClientOp, ServerEvent};
use rookla_proto::{Permissions, Snowflake};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{interval_at, timeout, Instant};

use crate::api::perms::{member_role_ids, GuildSnapshot};
use crate::api::{load_guild_detail, load_user, users::list_dms};
use crate::events::{Envelope, RecvError as BusRecvError, Subscription, Topic};
use crate::guard::Control;
use crate::state::{db_id, sf, AppState};

const IDENTIFY_TIMEOUT: Duration = Duration::from_secs(10);
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
/// Connections without a heartbeat for this long are closed.
const HEARTBEAT_GRACE: Duration = Duration::from_secs(45);
const MAX_CLIENT_MESSAGE: usize = 16 * 1024;
/// A peer that stops reading fills the TCP buffer and blocks sends; without
/// a bound, the heartbeat and revocation checks in the same loop never run.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

/// Close codes in the application range (4000-4999).
pub mod codes {
    pub const UNKNOWN_ERROR: u16 = 4000;
    pub const DECODE_ERROR: u16 = 4001;
    pub const NOT_AUTHENTICATED: u16 = 4003;
    pub const AUTHENTICATION_FAILED: u16 = 4004;
    /// The session was revoked (logout, password change, suspension).
    /// The client must not reconnect with the same credentials.
    pub const SESSION_REVOKED: u16 = 4005;
    /// The user has too many concurrent gateway connections.
    pub const TOO_MANY_CONNECTIONS: u16 = 4008;
    pub const SESSION_TIMEOUT: u16 = 4009;
    /// The client fell behind; it should reconnect and resync.
    pub const RESYNC: u16 = 4010;
}

pub async fn upgrade(
    State(state): State<Arc<AppState>>,
    crate::auth::ClientIp(ip): crate::auth::ClientIp,
    ws: WebSocketUpgrade,
) -> Response {
    // Unauthenticated sockets hold resources until identify: limit per IP.
    if let Err(err) = state.rate_limit(&format!("gateway:{ip}"), state.config.limits.gateway) {
        return axum::response::IntoResponse::into_response(err);
    }
    ws.max_message_size(MAX_CLIENT_MESSAGE)
        .on_upgrade(move |socket| async move {
            if let Err(err) = run(state, socket).await {
                tracing::debug!(error = %err, "gateway connection ended with error");
            }
        })
}

async fn close(socket: &mut WebSocket, code: u16, reason: &'static str) {
    let frame = WsMessage::Close(Some(CloseFrame {
        code,
        reason: Utf8Bytes::from_static(reason),
    }));
    let _ = timeout(SEND_TIMEOUT, socket.send(frame)).await;
}

async fn send(socket: &mut WebSocket, msg: WsMessage) -> anyhow::Result<()> {
    timeout(SEND_TIMEOUT, socket.send(msg))
        .await
        .map_err(|_| anyhow::anyhow!("send timed out"))??;
    Ok(())
}

async fn send_event(socket: &mut WebSocket, event: &ServerEvent) -> anyhow::Result<()> {
    let json = serde_json::to_string(event)?;
    send(socket, WsMessage::Text(json.into())).await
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
    let Some(ClientOp::Identify { token, status }) = parse_op(&first) else {
        close(&mut socket, codes::NOT_AUTHENTICATED, "expected identify").await;
        return Ok(());
    };
    let Some(claims) = state.tokens.verify_access_claims(&token) else {
        close(&mut socket, codes::AUTHENTICATION_FAILED, "invalid token").await;
        return Ok(());
    };
    let user_id = claims.user_id;
    let session_id = claims.session_id;
    if !state.guard.is_allowed(user_id, session_id) {
        close(&mut socket, codes::SESSION_REVOKED, "session revoked").await;
        return Ok(());
    }
    // Held for the lifetime of the connection.
    let Some(_slot) = state
        .guard
        .acquire_gateway(user_id, state.config.limits.gateway_connections)
    else {
        close(
            &mut socket,
            codes::TOO_MANY_CONNECTIONS,
            "too many connections",
        )
        .await;
        return Ok(());
    };

    // 2. Subscribe first, then snapshot.
    let mut control = state.guard.subscribe();
    let mut events = state.bus.subscribe(user_id);
    // Online before the snapshot, so READY includes the user's own status.
    let presence = crate::presence::PresenceHandle::connect(
        state.clone(),
        user_id,
        status.unwrap_or_default(),
    )
    .await;
    let (ready, mut session) = match build_ready(&state, user_id, &events).await {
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
                        Some(ClientOp::Presence { status }) => {
                            // Extra changes are dropped; the next one counts.
                            let rule = crate::ratelimit::Rule::new(5, 10);
                            if state.rate_limit(&format!("presence:{user_id}"), rule).is_ok() {
                                presence.update(status).await;
                            }
                        }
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
                    Err(BusRecvError::Lagged) => {
                        close(&mut socket, codes::RESYNC, "lagging, reconnect").await;
                        break;
                    }
                    Err(BusRecvError::Closed) => {
                        close(&mut socket, close_code::AWAY, "server shutting down").await;
                        break;
                    }
                };
                match session.route(&state, &envelope).await {
                    Route::Skip => {}
                    Route::Forward => {
                        send(&mut socket, WsMessage::Text(envelope.json.clone().into())).await?;
                    }
                    Route::Replace(event) => send_event(&mut socket, &event).await?,
                    Route::ReplaceMany(events) => {
                        for event in &events {
                            send_event(&mut socket, event).await?;
                        }
                    }
                    Route::Resync => {
                        close(&mut socket, codes::RESYNC, "state reload failed, reconnect").await;
                        break;
                    }
                }
            }
            signal = control.recv() => {
                if matches!(signal, Ok(Control::Resync { user }) if user == user_id) {
                    close(&mut socket, codes::RESYNC, "state changed, reconnect").await;
                    break;
                }
                let revoked = match signal {
                    Ok(Control::RevokeSession { user, session }) => {
                        user == user_id && session_id == Some(session)
                    }
                    Ok(Control::RevokeUser { user, except }) => {
                        user == user_id && (except.is_none() || except != session_id)
                    }
                    // Missed signals: fall back to the authoritative check.
                    Err(RecvError::Lagged(_)) => !state.guard.is_allowed(user_id, session_id),
                    Err(RecvError::Closed) | Ok(Control::Resync { .. }) => false,
                };
                if revoked {
                    close(&mut socket, codes::SESSION_REVOKED, "session revoked").await;
                    break;
                }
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

/// What to do with a bus event for one connection.
enum Route {
    Skip,
    /// Send the shared pre-serialized JSON.
    Forward,
    /// Send a connection-specific version of the event.
    Replace(Box<ServerEvent>),
    /// Send several connection-specific events instead.
    ReplaceMany(Vec<ServerEvent>),
    /// The view could not be recomputed: close so the client reloads.
    Resync,
}

/// Per-connection view: visible guild channels. The event bus already
/// delivers only the user's topics (see [`crate::events`]).
///
/// Guild events are published once per guild, but members can see different
/// channels. Channel-scoped events are therefore filtered here against the
/// channels this user may view, and channel events are re-addressed with the
/// user's own permissions.
struct Session {
    user_id: Snowflake,
    /// Visible guild channel -> (guild, my permissions in it).
    channels: HashMap<Snowflake, (Snowflake, Permissions)>,
    /// My role ids per guild, loaded on demand. Role assignments always
    /// publish my MEMBER_UPDATE, which drops the entry, so role and channel
    /// events need no per-connection query.
    roles: HashMap<Snowflake, Vec<i64>>,
}

impl Session {
    fn can_view(&self, channel_id: Snowflake) -> bool {
        self.channels
            .get(&channel_id)
            .is_some_and(|(_, p)| p.has(Permissions::VIEW_CHANNELS))
    }

    fn add_guild_channels(&mut self, guild_id: Snowflake, channels: &[Channel]) {
        self.channels.retain(|_, (g, _)| *g != guild_id);
        for c in channels {
            if let Some(p) = c.my_permissions {
                self.channels.insert(c.id, (guild_id, p));
            }
        }
    }

    fn drop_guild(&mut self, guild_id: Snowflake) {
        self.channels.retain(|_, (g, _)| *g != guild_id);
        self.roles.remove(&guild_id);
    }

    /// Recomputes visible channels of a guild after permission changes and
    /// returns them. The guild data is loaded once per event and shared by
    /// all connections. `Err` means the database could not be read: the
    /// caller must resync rather than keep or drop the view silently.
    async fn reload_guild(
        &mut self,
        state: &AppState,
        envelope: &Envelope,
        guild_id: Snowflake,
    ) -> Result<Vec<Channel>, ()> {
        let roles = match self.roles.get(&guild_id) {
            Some(roles) => roles.clone(),
            None => match member_role_ids(&state.db, guild_id, self.user_id).await {
                Ok(Some(roles)) => {
                    self.roles.insert(guild_id, roles.clone());
                    roles
                }
                // No longer a member: hide everything.
                Ok(None) => {
                    self.channels.retain(|_, (g, _)| *g != guild_id);
                    return Ok(Vec::new());
                }
                Err(_) => return Err(()),
            },
        };
        let snapshot = envelope
            .guild_snapshot
            .0
            .get_or_init(|| async {
                GuildSnapshot::load(&state.db, guild_id)
                    .await
                    .ok()
                    .map(Arc::new)
            })
            .await;
        let Some(snapshot) = snapshot else {
            return Err(());
        };
        let channels = snapshot.visible_channels(self.user_id, roles);
        self.add_guild_channels(guild_id, &channels);
        Ok(channels)
    }

    async fn reload_then_forward(
        &mut self,
        state: &AppState,
        envelope: &Envelope,
        guild_id: Snowflake,
    ) -> Route {
        match self.reload_guild(state, envelope, guild_id).await {
            Ok(_) => Route::Forward,
            Err(()) => Route::Resync,
        }
    }

    async fn route(&mut self, state: &AppState, envelope: &Envelope) -> Route {
        let me = self.user_id;
        let guild_topic = matches!(envelope.topic, Topic::Guild(_));
        match &envelope.event {
            ServerEvent::GuildCreate(detail) => {
                let guild_id = detail.guild.id;
                self.roles.remove(&guild_id);
                // The payload was built before this subscription existed, so
                // permission changes in between were missed: recompute.
                match self.reload_guild(state, envelope, guild_id).await {
                    Ok(channels) if channels == detail.channels => Route::Forward,
                    Ok(channels) => {
                        let mut detail = detail.clone();
                        detail.channels = channels;
                        Route::Replace(Box::new(ServerEvent::GuildCreate(detail)))
                    }
                    Err(()) => Route::Resync,
                }
            }
            ServerEvent::GuildDelete { id } => {
                self.drop_guild(*id);
                Route::Forward
            }
            ServerEvent::MemberRemove { guild_id, user_id } if *user_id == me => {
                self.drop_guild(*guild_id);
                Route::Forward
            }

            // Channel-scoped events in guilds: only for visible channels.
            ServerEvent::MessageCreate(m) | ServerEvent::MessageUpdate(m) if guild_topic => {
                if self.can_view(m.channel_id) {
                    Route::Forward
                } else {
                    Route::Skip
                }
            }
            ServerEvent::MessageDelete { channel_id, .. }
            | ServerEvent::AttachmentDelete { channel_id, .. }
            | ServerEvent::TypingStart { channel_id, .. }
                if guild_topic =>
            {
                if self.can_view(*channel_id) {
                    Route::Forward
                } else {
                    Route::Skip
                }
            }
            // DM calls come on the user's own topic.
            ServerEvent::VoiceStateUpdate(vs) if vs.guild_id.is_none() => Route::Forward,
            ServerEvent::VoiceStateRemove { guild_id: None, .. } => Route::Forward,
            ServerEvent::VoiceStateUpdate(vs) => {
                if self.can_view(vs.channel_id) {
                    Route::Forward
                } else {
                    Route::Skip
                }
            }
            ServerEvent::VoiceStateRemove { channel_id, .. } => {
                if self.can_view(*channel_id) {
                    Route::Forward
                } else {
                    Route::Skip
                }
            }
            ServerEvent::ChannelCreate(c) | ServerEvent::ChannelUpdate(c) if guild_topic => {
                let Some(guild_id) = c.guild_id else {
                    return Route::Skip;
                };
                let was_visible = self.can_view(c.id);
                if self.reload_guild(state, envelope, guild_id).await.is_err() {
                    return Route::Resync;
                }
                match self.channels.get(&c.id) {
                    Some((_, perms)) => {
                        let mut mine = c.clone();
                        mine.my_permissions = Some(*perms);
                        if was_visible {
                            return Route::Replace(Box::new(ServerEvent::ChannelUpdate(mine)));
                        }
                        // Newly visible: also show who is in it (voice).
                        let mut events = vec![ServerEvent::ChannelCreate(mine)];
                        let only = HashSet::from([c.id]);
                        if let Ok(states) =
                            crate::voice::guild_voice_states(state, guild_id, &only).await
                        {
                            events.extend(states.into_iter().map(ServerEvent::VoiceStateUpdate));
                        }
                        Route::ReplaceMany(events)
                    }
                    None if was_visible => Route::Replace(Box::new(ServerEvent::ChannelDelete {
                        id: c.id,
                        guild_id: Some(guild_id),
                    })),
                    None => Route::Skip,
                }
            }
            ServerEvent::ChannelDelete { id, .. } if guild_topic => {
                if self.channels.remove(id).is_some() {
                    Route::Forward
                } else {
                    Route::Skip
                }
            }

            // Role changes may change what this user can see.
            ServerEvent::RoleUpdate(role) => {
                self.reload_then_forward(state, envelope, role.guild_id)
                    .await
            }
            ServerEvent::RoleDelete { id, guild_id } => {
                if let Some(roles) = self.roles.get_mut(guild_id) {
                    roles.retain(|r| *r != db_id(*id));
                }
                self.reload_then_forward(state, envelope, *guild_id).await
            }
            ServerEvent::MemberUpdate { guild_id, member } if member.user.id == me => {
                self.roles.remove(guild_id);
                self.reload_then_forward(state, envelope, *guild_id).await
            }
            _ => Route::Forward,
        }
    }
}

async fn build_ready(
    state: &AppState,
    user_id: Snowflake,
    events: &Subscription,
) -> anyhow::Result<(ServerEvent, Session)> {
    let user = load_user(state, user_id)
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    let guild_ids: Vec<i64> =
        sqlx::query_scalar("SELECT guild_id FROM members WHERE user_id = $1 ORDER BY joined_at")
            .bind(db_id(user_id))
            .fetch_all(&state.db)
            .await?;
    // Before loading the guilds, so their state includes anything published
    // before the subscription. A guild left in between fails to load below
    // (the client reconnects); one joined in between arrives as GUILD_CREATE
    // on the user's topic.
    for &id in &guild_ids {
        events.add_topic(Topic::Guild(sf(id)));
    }

    let mut session = Session {
        user_id,
        channels: HashMap::new(),
        roles: HashMap::new(),
    };
    let mut guilds = Vec::with_capacity(guild_ids.len());
    for id in guild_ids {
        let id = sf(id);
        let detail = load_guild_detail(state, id, user_id)
            .await
            .map_err(|e| anyhow::anyhow!(e.message))?;
        session.add_guild_channels(id, &detail.channels);
        guilds.push(detail);
    }
    let remote_dms = crate::federation::list_remote_dms(state, user_id)
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    let dm_channels = list_dms(state, user_id)
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    // Read states of every text channel and DM in the payload.
    let channel_ids: Vec<Snowflake> = guilds
        .iter()
        .flat_map(|g| g.channels.iter())
        .chain(dm_channels.iter())
        .filter(|c| c.kind != ChannelKind::Voice)
        .map(|c| c.id)
        .collect();
    let read_states = crate::api::read_states::load_read_states(state, user_id, &channel_ids)
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    let targets: Vec<Snowflake> = guilds
        .iter()
        .map(|g| g.guild.id)
        .chain(channel_ids.iter().copied())
        .collect();
    let notification_settings = crate::api::notification_settings::load(state, user_id, &targets)
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    let dm_voice_states = crate::voice::dm_voice_states(state, user_id)
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    let presences = crate::presence::dm_presences(state, user_id)
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    let privacy = if user.handle.server_name() == state.config.server_name {
        Some(
            crate::api::privacy::load_privacy(state, user_id)
                .await
                .map_err(|e| anyhow::anyhow!(e.message))?,
        )
    } else {
        None
    };

    let push_kinds = if privacy.is_some() {
        state.config.push.kinds()
    } else {
        Vec::new()
    };
    Ok((
        ServerEvent::Ready {
            user,
            guilds,
            dm_channels,
            remote_dms,
            privacy,
            read_states,
            notification_settings,
            presences,
            dm_voice_states,
            voice_available: state.voice.is_some(),
            push_kinds,
            heartbeat_interval_ms: HEARTBEAT_INTERVAL.as_millis() as u64,
        },
        session,
    ))
}
