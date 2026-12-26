//! Voice and video channels backed by LiveKit.
//!
//! See [`rookla_proto::voice`]. The server:
//! - issues join tokens after checking CONNECT / SPEAK / VIDEO,
//! - learns who is connected from signed LiveKit webhooks and keeps that in
//!   `voice_states`, announcing changes on the gateway,
//! - watches the event bus and re-checks connected users whenever roles,
//!   overwrites, memberships or channels change, removing participants or
//!   narrowing what they may publish,
//! - periodically reconciles `voice_states` with LiveKit in case webhooks
//!   were lost.

pub mod livekit;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::Json;
use rookla_proto::gateway::ServerEvent;
use rookla_proto::voice::{
    MoveVoiceMemberRequest, UpdateSelfVoiceRequest, UpdateVoiceMemberRequest, VoiceJoinResponse,
    VoiceState,
};
use rookla_proto::{Permissions, Snowflake};

pub use self::livekit::VoiceConfig;
use self::livekit::{JoinGrant, ParticipantInfo, PublishRights, RoomService};
use tokio::task::JoinSet;

use crate::api::{
    channel_access, channel_access_on, guild_access, load_user, member_or_none, ChannelAccess,
    ChannelRow, KIND_DM, KIND_VOICE,
};
use crate::audit;
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::events::{Envelope, RecvError, Topic};
use crate::state::{db_id, sf, AppState, UserRow};
use sqlx::AssertSqlSafe;

const RECONCILE_INTERVAL: Duration = Duration::from_secs(300);

/// The server's LiveKit connection, present when voice is configured.
pub struct Voice {
    pub rooms: RoomService,
    /// Members moved into a channel (channel, user) and until when: the
    /// user limit doesn't apply to their join.
    moves: std::sync::Mutex<HashMap<(Snowflake, Snowflake), std::time::Instant>>,
}

/// How long a move may take until the member joins the new room.
const MOVE_GRACE: Duration = Duration::from_secs(120);

impl Voice {
    pub fn new(config: VoiceConfig) -> Self {
        Self {
            rooms: RoomService::new(config),
            moves: std::sync::Mutex::default(),
        }
    }

    fn allow_move(&self, channel_id: Snowflake, user_id: Snowflake) {
        let mut moves = self.moves.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        moves.retain(|_, until| *until > now);
        moves.insert((channel_id, user_id), now + MOVE_GRACE);
    }

    fn take_move(&self, channel_id: Snowflake, user_id: Snowflake) -> bool {
        let mut moves = self.moves.lock().unwrap_or_else(|e| e.into_inner());
        moves
            .remove(&(channel_id, user_id))
            .is_some_and(|until| until > std::time::Instant::now())
    }
}

fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "voice_unavailable",
        "voice is not configured on this server",
    )
}

/// Rooms are namespaced by server name, so several Rookla servers can
/// share one LiveKit deployment (each ignores the others' webhooks).
fn room_name(state: &AppState, channel_id: Snowflake) -> String {
    format!("{}/{channel_id}", state.config.server_name)
}

/// The channel id of one of this server's rooms.
fn parse_room(state: &AppState, room: &str) -> Option<Snowflake> {
    room.strip_prefix(&state.config.server_name)?
        .strip_prefix('/')?
        .parse::<u64>()
        .ok()
        .map(Snowflake)
}

fn identity(user_id: Snowflake) -> String {
    user_id.to_string()
}

// ----------------------------------------------------------------- loading

const VOICE_SELECT: &str = "SELECT v.channel_id, v.guild_id, v.joined_at,
        u.id, u.username, u.home_server, u.display_name, u.avatar_hash,
            u.frame_hash, u.nameplate_hash,
        (vm.user_id IS NOT NULL) AS server_muted,
        v.self_mute, v.self_deaf, v.self_video, v.self_stream
     FROM voice_states v
     JOIN users u ON u.id = v.user_id
     LEFT JOIN voice_mutes vm ON vm.guild_id = v.guild_id AND vm.user_id = v.user_id";

#[derive(sqlx::FromRow)]
struct VoiceRow {
    channel_id: i64,
    guild_id: Option<i64>,
    joined_at: time::OffsetDateTime,
    id: i64,
    username: String,
    home_server: Option<String>,
    display_name: String,
    avatar_hash: Option<String>,
    frame_hash: Option<String>,
    nameplate_hash: Option<String>,
    server_muted: bool,
    self_mute: bool,
    self_deaf: bool,
    self_video: bool,
    self_stream: bool,
}

impl AppState {
    fn voice_state_from_row(&self, row: VoiceRow) -> VoiceState {
        VoiceState {
            guild_id: row.guild_id.map(sf),
            channel_id: sf(row.channel_id),
            server_muted: row.server_muted,
            self_mute: row.self_mute,
            self_deaf: row.self_deaf,
            self_video: row.self_video,
            self_stream: row.self_stream,
            joined_at: row.joined_at,
            user: self.user_from_row(UserRow {
                id: row.id,
                username: row.username,
                home_server: row.home_server,
                display_name: row.display_name,
                avatar_hash: row.avatar_hash,
                frame_hash: row.frame_hash,
                nameplate_hash: row.nameplate_hash,
            }),
        }
    }
}

/// Voice states of a guild in the given (visible) channels.
pub async fn guild_voice_states(
    state: &AppState,
    guild_id: Snowflake,
    visible: Option<&HashSet<Snowflake>>,
) -> ApiResult<Vec<VoiceState>> {
    let rows: Vec<VoiceRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{VOICE_SELECT} WHERE v.guild_id = $1 ORDER BY v.joined_at"
    )))
    .bind(db_id(guild_id))
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .filter(|r| visible.is_none_or(|v| v.contains(&sf(r.channel_id))))
        .map(|r| state.voice_state_from_row(r))
        .collect())
}

/// Users in calls of the user's DMs.
pub async fn dm_voice_states(state: &AppState, user_id: Snowflake) -> ApiResult<Vec<VoiceState>> {
    let rows: Vec<VoiceRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{VOICE_SELECT} WHERE v.guild_id IS NULL AND v.channel_id IN (
             SELECT channel_id FROM dm_participants WHERE user_id = $1)
         ORDER BY v.joined_at"
    )))
    .bind(db_id(user_id))
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| state.voice_state_from_row(r))
        .collect())
}

/// Sends a voice event to everyone who sees the channel: the guild, or the
/// participants of a DM.
async fn publish(
    state: &AppState,
    guild_id: Option<Snowflake>,
    channel_id: Snowflake,
    event: ServerEvent,
) {
    match guild_id {
        Some(g) => state.bus.publish(Topic::Guild(g), event),
        None => {
            let users: Vec<i64> = sqlx::query_scalar(
                "SELECT user_id FROM dm_participants WHERE channel_id = $1",
            )
            .bind(db_id(channel_id))
            .fetch_all(&state.db)
            .await
            .unwrap_or_else(|err| {
                tracing::error!(error = %err, %channel_id, "a call event was not delivered");
                Vec::new()
            });
            for u in users {
                state.bus.publish(Topic::User(sf(u)), event.clone());
            }
        }
    }
}

async fn load_voice_state(
    state: &AppState,
    channel_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<Option<VoiceState>> {
    let row: Option<VoiceRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{VOICE_SELECT} WHERE v.channel_id = $1 AND v.user_id = $2"
    )))
    .bind(db_id(channel_id))
    .bind(db_id(user_id))
    .fetch_optional(&state.db)
    .await?;
    Ok(row.map(|r| state.voice_state_from_row(r)))
}

async fn is_muted(state: &AppState, guild_id: Snowflake, user_id: Snowflake) -> ApiResult<bool> {
    let muted: Option<i64> =
        sqlx::query_scalar("SELECT user_id FROM voice_mutes WHERE guild_id = $1 AND user_id = $2")
            .bind(db_id(guild_id))
            .bind(db_id(user_id))
            .fetch_optional(&state.db)
            .await?;
    Ok(muted.is_some())
}

/// What a user may publish in a voice channel, or `None` if they may not
/// be connected to it at all (no access, not a voice channel, no CONNECT,
/// suspended).
async fn rights_for(
    state: &AppState,
    channel_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<Option<(Option<Snowflake>, PublishRights)>> {
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM users
             WHERE id = $1 AND suspended_at IS NULL AND deleted_at IS NULL)",
    )
    .bind(db_id(user_id))
    .fetch_one(&state.db)
    .await?;
    if !active {
        return Ok(None);
    }
    let (row, access) = match channel_access(state, channel_id, user_id).await {
        Ok(v) => v,
        Err(e) if e.status == StatusCode::NOT_FOUND => return Ok(None),
        Err(e) => return Err(e),
    };
    let ChannelAccess::Guild { guild_id, access } = access else {
        // DM calls: both participants may talk and show video, unless
        // one of them blocks the other.
        if row.kind != KIND_DM || crate::api::privacy::dm_blocked(state, channel_id).await? {
            return Ok(None);
        }
        return Ok(Some((None, PublishRights::ALL)));
    };
    if row.kind != KIND_VOICE || !access.permissions.has(Permissions::CONNECT) {
        return Ok(None);
    }
    let muted = is_muted(state, guild_id, user_id).await?;
    Ok(Some((
        Some(guild_id),
        // A server mute takes away the microphone and screen sharing (which
        // can carry audio too); the camera stays.
        PublishRights {
            microphone: access.permissions.has(Permissions::SPEAK) && !muted,
            camera: access.permissions.has(Permissions::VIDEO),
            screen: access.permissions.has(Permissions::VIDEO) && !muted,
        },
    )))
}

// ---------------------------------------------------------------- handlers

/// `POST /channels/{channel_id}/voice`: a token to join the channel's room.
pub async fn join(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
) -> ApiResult<Json<VoiceJoinResponse>> {
    let voice = state.voice.as_ref().ok_or_else(unavailable)?;
    state.rate_limit(&format!("voice:{me}"), state.config.limits.voice)?;
    let (row, access) = channel_access(&state, channel_id, me).await?;
    match access {
        ChannelAccess::Guild { access, .. } => {
            if row.kind != KIND_VOICE {
                return Err(not_voice());
            }
            access.require(Permissions::CONNECT)?;
            if !access.permissions.has(Permissions::MOVE_MEMBERS)
                && is_full(&state, &row, me).await?
            {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "voice_channel_full",
                    "the voice channel is full",
                ));
            }
        }
        ChannelAccess::Dm { .. } => {
            if crate::api::privacy::dm_blocked(&state, channel_id).await? {
                return Err(crate::api::privacy::dm_blocked_error());
            }
            // A call rings on the other side: the DM must be listed there.
            crate::api::users::reveal_dm(&state, channel_id, None).await?;
        }
    }
    let grant = grant_for(&state, voice, channel_id, me)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    Ok(Json(grant))
}

/// Whether a user is in a channel, and how many others are.
const PRESENT_AND_OTHERS: &str =
    "SELECT bool_or(user_id = $2) IS TRUE, count(*) FILTER (WHERE user_id <> $2)
     FROM voice_states WHERE channel_id = $1";

/// Whether a voice channel has no place for `me`. Whoever is connected
/// already may reconnect, also after the limit was lowered.
async fn is_full(state: &AppState, row: &ChannelRow, me: Snowflake) -> ApiResult<bool> {
    let Some(limit) = row.user_limit else {
        return Ok(false);
    };
    let (present, others): (bool, i64) = sqlx::query_as(PRESENT_AND_OTHERS)
        .bind(row.id)
        .bind(db_id(me))
        .fetch_one(&state.db)
        .await?;
    Ok(!present && others >= i64::from(limit))
}

/// A LiveKit token for `user_id` to join the channel's room, or `None` if
/// they may not connect to it.
async fn grant_for(
    state: &AppState,
    voice: &Voice,
    channel_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<Option<VoiceJoinResponse>> {
    let Some((_, rights)) = rights_for(state, channel_id, user_id).await? else {
        return Ok(None);
    };
    let user = load_user(state, user_id).await?;
    let metadata = serde_json::json!({ "handle": user.handle }).to_string();
    let config = voice.rooms.config();
    let token = config.join_token(&JoinGrant {
        room: &room_name(state, channel_id),
        identity: &identity(user_id),
        name: &user.display_name,
        metadata: &metadata,
        rights,
    });
    Ok(Some(VoiceJoinResponse {
        url: config.url.clone(),
        token,
        can_speak: rights.microphone,
        can_video: rights.camera,
        can_share_screen: rights.screen,
    }))
}

fn not_voice() -> ApiError {
    ApiError::bad_request("invalid_channel", "not a voice channel")
}

/// `POST /guilds/{guild_id}/members/{user_id}/voice/move`: moves a
/// connected member to another voice channel of the guild. Requires
/// MOVE_MEMBERS, CONNECT to the target channel and (for others) a higher
/// role; the member must be able to connect to the target too. The user
/// limit does not apply. The member's client gets `VOICE_MOVE` with a
/// token for the new room.
pub async fn move_member(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, user_id)): Path<(Snowflake, Snowflake)>,
    Json(req): Json<MoveVoiceMemberRequest>,
) -> ApiResult<StatusCode> {
    let voice = state.voice.as_ref().ok_or_else(unavailable)?;
    state.rate_limit(&format!("voice:{me}"), state.config.limits.voice)?;
    guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MOVE_MEMBERS)?;
    let target = req.channel_id;
    let (row, access) = channel_access(&state, target, me).await?;
    let ChannelAccess::Guild {
        guild_id: target_guild,
        access,
    } = access
    else {
        return Err(not_voice());
    };
    if target_guild != guild_id {
        return Err(ApiError::not_found("channel"));
    }
    if row.kind != KIND_VOICE {
        return Err(not_voice());
    }
    access.require(Permissions::CONNECT)?;
    if user_id != me {
        check_hierarchy(&state, guild_id, me, user_id).await?;
    }
    let from: Option<i64> = sqlx::query_scalar(
        "SELECT channel_id FROM voice_states WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(db_id(guild_id))
    .bind(db_id(user_id))
    .fetch_optional(&state.db)
    .await?;
    let from = from
        .map(sf)
        .ok_or_else(|| ApiError::not_found("voice state"))?;
    if from == target {
        return Ok(StatusCode::NO_CONTENT);
    }
    let grant = grant_for(&state, voice, target, user_id)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::FORBIDDEN,
                "voice_move_denied",
                "the member cannot connect to that channel",
            )
        })?;
    voice.allow_move(target, user_id);
    state.bus.publish(
        Topic::User(user_id),
        ServerEvent::VoiceMove {
            guild_id,
            from_channel_id: from,
            channel_id: target,
            voice: grant,
        },
    );
    if user_id != me {
        audit::record(
            &state,
            guild_id,
            me,
            audit::action::VOICE_MOVE,
            Some(user_id),
            &[
                ("from", &from.to_string()),
                ("channel", &target.to_string()),
            ],
        )
        .await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /channels/{channel_id}/voice/{user_id}`: disconnects a user
/// (yourself, or others with MOVE_MEMBERS and a higher role).
pub async fn disconnect(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((channel_id, user_id)): Path<(Snowflake, Snowflake)>,
) -> ApiResult<StatusCode> {
    let (_, access) = channel_access(&state, channel_id, me).await?;
    let guild_id = match access {
        ChannelAccess::Guild { guild_id, access } => {
            if user_id != me {
                access.require(Permissions::MOVE_MEMBERS)?;
                check_hierarchy(&state, guild_id, me, user_id).await?;
            }
            Some(guild_id)
        }
        // In DMs everyone only hangs up themselves.
        ChannelAccess::Dm { .. } if user_id == me => None,
        ChannelAccess::Dm { .. } => return Err(ApiError::forbidden()),
    };
    if load_voice_state(&state, channel_id, user_id)
        .await?
        .is_none()
    {
        return Err(ApiError::not_found("voice state"));
    }
    remove(&state, guild_id, channel_id, user_id).await;
    if let (true, Some(guild_id)) = (user_id != me, guild_id) {
        audit::record(
            &state,
            guild_id,
            me,
            audit::action::VOICE_DISCONNECT,
            Some(user_id),
            &[("channel", &channel_id.to_string())],
        )
        .await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /channels/{channel_id}/voice/decline`: declines the call of a DM.
/// Tells all participants (`CALL_DECLINE`), so the caller stops ringing and
/// my other sessions stop showing the call. A no-op if nobody else is in
/// the call.
pub async fn decline(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
) -> ApiResult<StatusCode> {
    state.rate_limit(&format!("voice:{me}"), state.config.limits.voice)?;
    let (_, access) = channel_access(&state, channel_id, me).await?;
    if !matches!(access, ChannelAccess::Dm { .. }) {
        return Err(ApiError::bad_request("invalid_channel", "not a DM"));
    }
    let others: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM voice_states WHERE channel_id = $1 AND user_id <> $2",
    )
    .bind(db_id(channel_id))
    .bind(db_id(me))
    .fetch_one(&state.db)
    .await?;
    if others > 0 {
        publish(
            &state,
            None,
            channel_id,
            ServerEvent::CallDecline {
                channel_id,
                user_id: me,
            },
        )
        .await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `PATCH /channels/{channel_id}/voice/@me`: what my client reports about
/// my microphone, sound, camera and screen, so others see it outside the
/// room. 404 if I'm not connected to the channel.
pub async fn update_self(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
    Json(req): Json<UpdateSelfVoiceRequest>,
) -> ApiResult<StatusCode> {
    state.rate_limit(
        &format!("voice-self:{me}"),
        crate::ratelimit::Rule::new(20, 10),
    )?;
    let guild: Option<Option<i64>> = sqlx::query_scalar(
        "UPDATE voice_states SET self_mute = COALESCE($3, self_mute),
                self_deaf = COALESCE($4, self_deaf), self_video = COALESCE($5, self_video),
                self_stream = COALESCE($6, self_stream)
         WHERE channel_id = $1 AND user_id = $2 RETURNING guild_id",
    )
    .bind(db_id(channel_id))
    .bind(db_id(me))
    .bind(req.self_mute)
    .bind(req.self_deaf)
    .bind(req.self_video)
    .bind(req.self_stream)
    .fetch_optional(&state.db)
    .await?;
    let guild_id = guild.ok_or_else(|| ApiError::not_found("voice state"))?;
    if let Some(vs) = load_voice_state(&state, channel_id, me).await? {
        publish(
            &state,
            guild_id.map(sf),
            channel_id,
            ServerEvent::VoiceStateUpdate(vs),
        )
        .await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `PATCH /guilds/{guild_id}/members/{user_id}/voice`: server mute.
pub async fn update_member(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, user_id)): Path<(Snowflake, Snowflake)>,
    Json(req): Json<UpdateVoiceMemberRequest>,
) -> ApiResult<StatusCode> {
    guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MUTE_MEMBERS)?;
    if guild_access(&state.db, guild_id, user_id).await.is_err() {
        return Err(ApiError::not_found("member"));
    }
    if user_id != me {
        check_hierarchy(&state, guild_id, me, user_id).await?;
    }
    if req.muted {
        sqlx::query(
            "INSERT INTO voice_mutes (guild_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
    } else {
        sqlx::query("DELETE FROM voice_mutes WHERE guild_id = $1 AND user_id = $2")
    }
    .bind(db_id(guild_id))
    .bind(db_id(user_id))
    .execute(&state.db)
    .await?;
    audit::record(
        &state,
        guild_id,
        me,
        if req.muted {
            audit::action::VOICE_MUTE
        } else {
            audit::action::VOICE_UNMUTE
        },
        Some(user_id),
        &[],
    )
    .await;

    // Apply to current connections and tell everyone.
    let channels: Vec<i64> = sqlx::query_scalar(
        "SELECT channel_id FROM voice_states WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(db_id(guild_id))
    .bind(db_id(user_id))
    .fetch_all(&state.db)
    .await?;
    enforce(&state, guild_id, Scope::User(user_id)).await;
    for channel_id in channels {
        if let Some(vs) = load_voice_state(&state, sf(channel_id), user_id).await? {
            state
                .bus
                .publish(Topic::Guild(guild_id), ServerEvent::VoiceStateUpdate(vs));
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Owners can act on everyone else; others only below their top role.
async fn check_hierarchy(
    state: &AppState,
    guild_id: Snowflake,
    actor: Snowflake,
    target: Snowflake,
) -> ApiResult<()> {
    let mine = guild_access(&state.db, guild_id, actor).await?;
    if target == mine.owner_id {
        return Err(ApiError::forbidden());
    }
    match member_or_none(guild_access(&state.db, guild_id, target).await)? {
        Some(theirs) if theirs.top_position >= mine.top_position => Err(ApiError::forbidden()),
        _ => Ok(()),
    }
}

/// `POST /voice/webhook`: LiveKit participant events.
pub async fn webhook(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let voice = state.voice.as_ref().ok_or_else(unavailable)?;
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(ApiError::unauthorized)?;
    let event = voice
        .rooms
        .config()
        .verify_webhook(auth, &body)
        .ok_or_else(ApiError::unauthorized)?;
    let room = event
        .room
        .as_ref()
        .and_then(|r| parse_room(&state, &r.name));
    let Some(channel_id) = room else {
        return Ok(StatusCode::NO_CONTENT); // not one of ours
    };
    match (event.event.as_str(), &event.participant) {
        ("participant_joined", Some(p)) => {
            if let Some(caller) = on_join(&state, channel_id, p).await? {
                crate::push::notify::call_started(&state, channel_id, caller);
            }
        }
        ("participant_left", Some(p)) => on_leave(&state, channel_id, p).await?,
        ("room_finished", _) => on_room_finished(&state, channel_id).await?,
        _ => {}
    }
    Ok(StatusCode::NO_CONTENT)
}

// ------------------------------------------------------------ state changes

/// Records a participant. Returns the user if they started a DM call (the
/// first one in, not someone reconnecting).
async fn on_join(
    state: &AppState,
    channel_id: Snowflake,
    p: &ParticipantInfo,
) -> ApiResult<Option<Snowflake>> {
    let Ok(user_id) = p.identity.parse::<u64>().map(Snowflake) else {
        return Ok(None);
    };
    let Some((guild_id, _)) = rights_for(state, channel_id, user_id).await? else {
        // Token was valid but access is gone (or never existed): kick.
        kick_joined(state, channel_id, p).await;
        return Ok(None);
    };
    let mut tx = state.db.begin().await?;
    let starts_call = guild_id.is_none() && {
        // One at a time: of two people joining at once, one starts the call.
        sqlx::query("SELECT 1 FROM channels WHERE id = $1 FOR NO KEY UPDATE")
            .bind(db_id(channel_id))
            .execute(&mut *tx)
            .await?;
        let present: i64 =
            sqlx::query_scalar("SELECT count(*) FROM voice_states WHERE channel_id = $1")
                .bind(db_id(channel_id))
                .fetch_one(&mut *tx)
                .await?;
        present == 0
    };
    if guild_id.is_some() && over_limit(state, &mut tx, channel_id, user_id).await? {
        // Two members got a token for the last free place: the later join
        // leaves again.
        drop(tx);
        kick_joined(state, channel_id, p).await;
        return Ok(None);
    }
    sqlx::query(
        "INSERT INTO voice_states (channel_id, user_id, guild_id, participant_sid)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (channel_id, user_id) DO UPDATE SET participant_sid = EXCLUDED.participant_sid,
             self_mute = false, self_deaf = false, self_video = false, self_stream = false",
    )
    .bind(db_id(channel_id))
    .bind(db_id(user_id))
    .bind(guild_id.map(db_id))
    .bind(&p.sid)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    if let Some(vs) = load_voice_state(state, channel_id, user_id).await? {
        publish(
            state,
            guild_id,
            channel_id,
            ServerEvent::VoiceStateUpdate(vs),
        )
        .await;
    }

    // One voice channel per user and server: leave the others.
    let others: Vec<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT channel_id, guild_id FROM voice_states WHERE user_id = $1 AND channel_id <> $2",
    )
    .bind(db_id(user_id))
    .bind(db_id(channel_id))
    .fetch_all(&state.db)
    .await?;
    for (other, other_guild) in others {
        remove(state, other_guild.map(sf), sf(other), user_id).await;
    }
    // The token may be older than a mute or a change of roles. After the
    // state exists, so that later changes find it.
    apply_rights(state, channel_id, user_id).await?;
    Ok(starts_call.then_some(user_id))
}

/// Tells LiveKit what a connected user may publish now, or removes them if
/// they may not be there any more.
async fn apply_rights(
    state: &AppState,
    channel_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<()> {
    let Some(voice) = &state.voice else {
        return Ok(());
    };
    let Some((_, rights)) = rights_for(state, channel_id, user_id).await? else {
        let guild_id: Option<Option<i64>> = sqlx::query_scalar(
            "SELECT guild_id FROM voice_states WHERE channel_id = $1 AND user_id = $2",
        )
        .bind(db_id(channel_id))
        .bind(db_id(user_id))
        .fetch_optional(&state.db)
        .await?;
        remove(state, guild_id.flatten().map(sf), channel_id, user_id).await;
        return Ok(());
    };
    if let Err(err) = voice
        .rooms
        .update_rights(&room_name(state, channel_id), &identity(user_id), rights)
        .await
    {
        tracing::warn!(error = %err, %channel_id, %user_id, "failed to update voice permissions");
    }
    Ok(())
}

/// Removes a participant that joined without a place (limit reached,
/// access gone). LiveKit has already let them in, so a failed removal is
/// retried a few times in the background instead of leaving them there
/// until the next reconcile.
///
/// LiveKit removes by identity only, so a retry first checks that the
/// connection is still the refused one (same participant SID): the user
/// may have left and joined again with a place, which must stay.
async fn kick_joined(state: &AppState, channel_id: Snowflake, p: &ParticipantInfo) {
    let Some(voice) = &state.voice else {
        return;
    };
    let room = room_name(state, channel_id);
    let identity = p.identity.clone();
    let Err(err) = voice.rooms.remove_participant(&room, &identity).await else {
        return;
    };
    tracing::warn!(error = %err, %channel_id, identity, "removing a voice participant failed, retrying");
    let rooms = voice.rooms.clone();
    let sid = p.sid.clone();
    tokio::spawn(async move {
        for delay in KICK_RETRIES {
            tokio::time::sleep(delay).await;
            match rooms.list_participants(&room).await {
                Ok(list) => {
                    if !list.iter().any(|x| x.identity == identity && x.sid == sid) {
                        // Gone, or connected again since.
                        return;
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, room, identity, "listing voice participants failed");
                    continue;
                }
            }
            match rooms.remove_participant(&room, &identity).await {
                Ok(()) => return,
                Err(err) => {
                    tracing::warn!(error = %err, room, identity, "removing a voice participant failed")
                }
            }
        }
    });
}

/// Pauses between attempts of [`kick_joined`]; the reconcile every
/// [`RECONCILE_INTERVAL`] tries again after that.
const KICK_RETRIES: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(10),
    Duration::from_secs(30),
];

/// Whether a joining member exceeds the channel's user limit. Joins of a
/// channel take turns (row lock held by `tx` until the voice state is
/// written), so the limit holds even for tokens issued at the same time.
/// Members with MOVE_MEMBERS, moved members and reconnects don't count.
async fn over_limit(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    channel_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<bool> {
    let (row, access) = channel_access_on(&mut *tx, channel_id, user_id).await?;
    let Some(limit) = row.user_limit else {
        return Ok(false);
    };
    if let ChannelAccess::Guild { access, .. } = &access {
        if access.permissions.has(Permissions::MOVE_MEMBERS) {
            return Ok(false);
        }
    }
    if state
        .voice
        .as_ref()
        .is_some_and(|v| v.take_move(channel_id, user_id))
    {
        return Ok(false);
    }
    sqlx::query("SELECT 1 FROM channels WHERE id = $1 FOR UPDATE")
        .bind(db_id(channel_id))
        .execute(&mut **tx)
        .await?;
    let (present, others): (bool, i64) = sqlx::query_as(PRESENT_AND_OTHERS)
        .bind(db_id(channel_id))
        .bind(db_id(user_id))
        .fetch_one(&mut **tx)
        .await?;
    Ok(!present && others >= i64::from(limit))
}

async fn on_leave(state: &AppState, channel_id: Snowflake, p: &ParticipantInfo) -> ApiResult<()> {
    let Ok(user_id) = p.identity.parse::<u64>().map(Snowflake) else {
        return Ok(());
    };
    let guild: Option<Option<i64>> = sqlx::query_scalar(
        "DELETE FROM voice_states WHERE channel_id = $1 AND user_id = $2 AND participant_sid = $3
         RETURNING guild_id",
    )
    .bind(db_id(channel_id))
    .bind(db_id(user_id))
    .bind(&p.sid)
    .fetch_optional(&state.db)
    .await?;
    if let Some(guild_id) = guild {
        publish_remove(state, guild_id.map(sf), channel_id, user_id).await;
    }
    Ok(())
}

async fn on_room_finished(state: &AppState, channel_id: Snowflake) -> ApiResult<()> {
    let rows: Vec<(Option<i64>, i64)> = sqlx::query_as(
        "DELETE FROM voice_states WHERE channel_id = $1 RETURNING guild_id, user_id",
    )
    .bind(db_id(channel_id))
    .fetch_all(&state.db)
    .await?;
    for (guild_id, user_id) in rows {
        publish_remove(state, guild_id.map(sf), channel_id, sf(user_id)).await;
    }
    Ok(())
}

async fn publish_remove(
    state: &AppState,
    guild_id: Option<Snowflake>,
    channel_id: Snowflake,
    user_id: Snowflake,
) {
    publish(
        state,
        guild_id,
        channel_id,
        ServerEvent::VoiceStateRemove {
            guild_id,
            channel_id,
            user_id,
        },
    )
    .await;
}

/// Removes a participant from LiveKit and forgets their voice state.
async fn remove(
    state: &AppState,
    guild_id: Option<Snowflake>,
    channel_id: Snowflake,
    user_id: Snowflake,
) {
    if let Some(voice) = &state.voice {
        if let Err(err) = voice
            .rooms
            .remove_participant(&room_name(state, channel_id), &identity(user_id))
            .await
        {
            tracing::warn!(error = %err, %channel_id, %user_id, "failed to remove voice participant");
        }
    }
    let deleted = sqlx::query("DELETE FROM voice_states WHERE channel_id = $1 AND user_id = $2")
        .bind(db_id(channel_id))
        .bind(db_id(user_id))
        .execute(&state.db)
        .await;
    match deleted {
        Ok(r) if r.rows_affected() > 0 => {
            publish_remove(state, guild_id, channel_id, user_id).await
        }
        Ok(_) => {}
        Err(err) => tracing::error!(error = %err, "failed to delete voice state"),
    }
}

/// Disconnects a user from every voice channel on this server (suspension).
pub async fn disconnect_everywhere(state: &AppState, user_id: Snowflake) {
    let rows: Vec<(i64, Option<i64>)> =
        match sqlx::query_as("SELECT channel_id, guild_id FROM voice_states WHERE user_id = $1")
            .bind(db_id(user_id))
            .fetch_all(&state.db)
            .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::error!(error = %err, "failed to load voice states");
                return;
            }
        };
    for (channel_id, guild_id) in rows {
        remove(state, guild_id.map(sf), sf(channel_id), user_id).await;
    }
}

/// Ends a DM call, e.g. after one participant blocked the other.
pub async fn end_dm_call(state: &AppState, channel_id: Snowflake) {
    let users: Vec<i64> = sqlx::query_scalar(
        "SELECT user_id FROM voice_states WHERE channel_id = $1 AND guild_id IS NULL",
    )
    .bind(db_id(channel_id))
    .fetch_all(&state.db)
    .await
    .unwrap_or_else(|err| {
        tracing::error!(error = %err, %channel_id, "a call could not be ended");
        Vec::new()
    });
    for user in users {
        remove(state, None, channel_id, sf(user)).await;
    }
}

// ------------------------------------------------------------- enforcement

/// Which connected users to re-check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Guild,
    Channel(Snowflake),
    User(Snowflake),
}

/// Re-checks connected users against current permissions: removes those who
/// lost access and updates what the others may publish.
pub async fn enforce(state: &AppState, guild_id: Snowflake, scope: Scope) {
    if let Err(err) = try_enforce(state, guild_id, scope).await {
        tracing::error!(error = %err.message, %guild_id, "voice enforcement failed");
    }
}

async fn try_enforce(state: &AppState, guild_id: Snowflake, scope: Scope) -> ApiResult<()> {
    let Some(voice) = &state.voice else {
        return Ok(());
    };
    let (channel, user) = match scope {
        Scope::Guild => (0, 0),
        Scope::Channel(c) => (db_id(c), 0),
        Scope::User(u) => (0, db_id(u)),
    };
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT channel_id, user_id FROM voice_states
         WHERE guild_id = $1 AND ($2 = 0 OR channel_id = $2) AND ($3 = 0 OR user_id = $3)",
    )
    .bind(db_id(guild_id))
    .bind(channel)
    .bind(user)
    .fetch_all(&state.db)
    .await?;

    let mut gone_rooms = HashSet::new();
    for (channel_id, user_id) in rows {
        let (channel_id, user_id) = (sf(channel_id), sf(user_id));
        let exists: Option<i64> = sqlx::query_scalar("SELECT id FROM channels WHERE id = $1")
            .bind(db_id(channel_id))
            .fetch_optional(&state.db)
            .await?;
        if exists.is_none() {
            if gone_rooms.insert(channel_id) {
                if let Err(err) = voice.rooms.delete_room(&room_name(state, channel_id)).await {
                    tracing::warn!(error = %err, "failed to delete voice room");
                }
            }
            remove(state, Some(guild_id), channel_id, user_id).await;
            continue;
        }
        apply_rights(state, channel_id, user_id).await?;
    }
    Ok(())
}

/// Starts the event listener and the periodic reconciliation.
pub fn spawn_background(state: Arc<AppState>) {
    if state.voice.is_none() {
        return;
    }
    tokio::spawn(listen(state.clone()));
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(RECONCILE_INTERVAL);
        loop {
            tick.tick().await;
            if let Err(err) = reconcile(&state).await {
                tracing::warn!(error = %err, "voice reconciliation failed");
            }
        }
    });
}

/// Re-checks waiting per guild; more than this many become a check of the
/// whole guild.
const MAX_WAITING_CHECKS: usize = 20;

/// Re-checks guilds side by side (each needs calls to LiveKit), but one
/// guild only once at a time, so an older result can't replace a newer one.
#[derive(Default)]
struct Checks {
    running: JoinSet<Snowflake>,
    waiting: HashMap<Snowflake, Vec<Scope>>,
}

impl Checks {
    fn add(&mut self, state: &Arc<AppState>, guild: Snowflake, scope: Scope) {
        match self.waiting.get_mut(&guild) {
            Some(waiting) => {
                if waiting.len() >= MAX_WAITING_CHECKS {
                    waiting.clear();
                    waiting.push(Scope::Guild);
                } else if !waiting.contains(&scope) && !waiting.contains(&Scope::Guild) {
                    waiting.push(scope);
                }
            }
            None => {
                self.waiting.insert(guild, Vec::new());
                self.start(state, guild, vec![scope]);
            }
        }
    }

    fn start(&mut self, state: &Arc<AppState>, guild: Snowflake, scopes: Vec<Scope>) {
        let state = state.clone();
        self.running.spawn(async move {
            for scope in scopes {
                enforce(&state, guild, scope).await;
            }
            guild
        });
    }

    fn done(&mut self, state: &Arc<AppState>, guild: Snowflake) {
        match self.waiting.get_mut(&guild).map(std::mem::take) {
            Some(scopes) if !scopes.is_empty() => self.start(state, guild, scopes),
            _ => {
                self.waiting.remove(&guild);
            }
        }
    }
}

async fn listen(state: Arc<AppState>) {
    let mut events = state.bus.subscribe_all();
    let mut checks = Checks::default();
    loop {
        let received = tokio::select! {
            Some(done) = checks.running.join_next() => {
                match done {
                    Ok(guild) => checks.done(&state, guild),
                    Err(err) => {
                        // A panic: which guild is unknown, so start over.
                        tracing::error!(error = %err, "a voice check failed");
                        checks = Checks::default();
                    }
                }
                continue;
            }
            received = events.recv() => received,
        };
        match received {
            Ok(envelope) => {
                if let Some((guild, scope)) = check_for(&envelope) {
                    checks.add(&state, guild, scope);
                }
            }
            Err(RecvError::Lagged) => {
                // That subscription is dead. The new one comes first, so
                // nothing is missed between it and the checks.
                events = state.bus.subscribe_all();
                let guilds: Vec<i64> = sqlx::query_scalar(
                    "SELECT DISTINCT guild_id FROM voice_states WHERE guild_id IS NOT NULL",
                )
                .fetch_all(&state.db)
                .await
                .unwrap_or_else(|err| {
                    tracing::error!(error = %err, "voice permissions were not re-checked");
                    Vec::new()
                });
                for g in guilds {
                    checks.add(&state, sf(g), Scope::Guild);
                }
            }
            Err(RecvError::Closed) => break,
        }
    }
}

/// Which users an event makes necessary to re-check.
fn check_for(envelope: &Envelope) -> Option<(Snowflake, Scope)> {
    let Topic::Guild(guild_id) = envelope.topic else {
        return None;
    };
    let scope = match &envelope.event {
        ServerEvent::RoleUpdate(_) | ServerEvent::RoleDelete { .. } => Scope::Guild,
        ServerEvent::GuildDelete { .. } => Scope::Guild,
        // May carry new category overwrites, which channels inherit.
        ServerEvent::CategoriesUpdate { .. } => Scope::Guild,
        ServerEvent::MemberUpdate { member, .. } => Scope::User(member.user.id),
        ServerEvent::MemberRemove { user_id, .. } => Scope::User(*user_id),
        ServerEvent::ChannelUpdate(c) => Scope::Channel(c.id),
        ServerEvent::ChannelDelete { id, .. } => Scope::Channel(*id),
        _ => return None,
    };
    Some((guild_id, scope))
}

/// Brings `voice_states` in line with the participants LiveKit reports.
///
/// People come and go while the rooms are listed, so nothing is done on the
/// word of that list alone: a state is only deleted if its connection (SID)
/// is still the one from before, and a missing one is only added if the
/// participant is still there when asked again.
pub async fn reconcile(state: &AppState) -> anyhow::Result<()> {
    let Some(voice) = &state.voice else {
        return Ok(());
    };
    let started = time::OffsetDateTime::now_utc();
    // Before asking LiveKit: whoever is recorded here was connected already.
    let before: Vec<(i64, i64, Option<i64>, String)> =
        sqlx::query_as("SELECT channel_id, user_id, guild_id, participant_sid FROM voice_states")
            .fetch_all(&state.db)
            .await?;
    let mut live: HashMap<(i64, i64), ParticipantInfo> = HashMap::new();
    for room in voice.rooms.list_rooms().await? {
        let Some(channel_id) = parse_room(state, &room) else {
            continue;
        };
        for p in voice.rooms.list_participants(&room).await? {
            if let Ok(user_id) = p.identity.parse::<u64>() {
                live.insert((db_id(channel_id), user_id as i64), p);
            }
        }
    }
    for (channel_id, user_id, guild_id, sid) in &before {
        if live.contains_key(&(*channel_id, *user_id)) {
            continue;
        }
        let deleted = sqlx::query(
            "DELETE FROM voice_states
             WHERE channel_id = $1 AND user_id = $2 AND participant_sid = $3",
        )
        .bind(channel_id)
        .bind(user_id)
        .bind(sid)
        .execute(&state.db)
        .await?;
        if deleted.rows_affected() > 0 {
            publish_remove(state, guild_id.map(sf), sf(*channel_id), sf(*user_id)).await;
        }
    }
    let known: HashMap<(i64, i64), &str> = before
        .iter()
        .map(|(c, u, _, sid)| ((*c, *u), sid.as_str()))
        .collect();
    for ((channel_id, user_id), p) in live {
        let recorded = known.get(&(channel_id, user_id)).copied();
        let result = if recorded == Some(p.sid.as_str()) {
            // In case an earlier update didn't reach LiveKit.
            apply_rights(state, sf(channel_id), sf(user_id)).await
        } else {
            add_missed(state, voice, sf(channel_id), sf(user_id), &p, started).await
        };
        // One failure mustn't keep the others from being checked.
        if let Err(err) = result {
            tracing::warn!(error = %err.message, channel_id, user_id, "a voice participant was not checked");
        }
    }
    Ok(())
}

/// Records a participant whose webhook got lost.
async fn add_missed(
    state: &AppState,
    voice: &Voice,
    channel_id: Snowflake,
    user_id: Snowflake,
    p: &ParticipantInfo,
    started: time::OffsetDateTime,
) -> ApiResult<()> {
    let still_there = match voice
        .rooms
        .list_participants(&room_name(state, channel_id))
        .await
    {
        Ok(list) => list
            .iter()
            .any(|x| x.identity == p.identity && x.sid == p.sid),
        Err(err) => {
            tracing::warn!(error = %err, %channel_id, "listing voice participants failed");
            false
        }
    };
    if !still_there {
        return Ok(());
    }
    // Recorded meanwhile, here or in a channel they switched to (joining
    // would take them out of that one).
    let newer: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM voice_states WHERE user_id = $1
             AND ((channel_id = $2 AND participant_sid = $3)
                  OR (channel_id <> $2 AND joined_at >= $4)))",
    )
    .bind(db_id(user_id))
    .bind(db_id(channel_id))
    .bind(&p.sid)
    .bind(started)
    .fetch_one(&state.db)
    .await?;
    if !newer {
        on_join(state, channel_id, p).await?;
    }
    Ok(())
}
