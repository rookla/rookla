//! Messages in guild channels and DMs.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{limits, EditMessageRequest, HistoryQuery, Message, SendMessageRequest};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::{Permissions, Snowflake};
use time::OffsetDateTime;

use super::{channel_access, ChannelAccess, ChannelRow, KIND_VOICE};
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, sf, AppState, UserRow};

const NONCE_MAX: usize = 64;

#[derive(sqlx::FromRow)]
struct MessageRow {
    id: i64,
    channel_id: i64,
    content: String,
    created_at: OffsetDateTime,
    edited_at: Option<OffsetDateTime>,
    author_id: i64,
    username: String,
    home_server: Option<String>,
    display_name: String,
    avatar_hash: Option<String>,
    mls_kind: Option<i16>,
    mls_data: Option<String>,
    mls_epoch: Option<i64>,
    sender_device: Option<i64>,
    mls_edit: bool,
    mention_everyone: bool,
    mention_here: bool,
    mention_roles: Vec<i64>,
}

const MESSAGE_SELECT: &str = "SELECT m.id, m.channel_id, m.content, m.created_at, m.edited_at,
            u.id AS author_id, u.username, u.home_server, u.display_name, u.avatar_hash,
            m.mls_kind, m.mls_data, m.mls_epoch, m.sender_device, m.mls_edit,
            m.mention_everyone, m.mention_here, m.mention_roles
     FROM messages m JOIN users u ON u.id = m.author_id";

fn to_message(state: &AppState, row: MessageRow, nonce: Option<String>) -> Message {
    Message {
        id: sf(row.id),
        channel_id: sf(row.channel_id),
        author: state.user_from_row(UserRow {
            id: row.author_id,
            username: row.username,
            home_server: row.home_server,
            display_name: row.display_name,
            avatar_hash: row.avatar_hash,
        }),
        content: row.content,
        created_at: row.created_at,
        edited_at: row.edited_at,
        nonce,
        encrypted: super::e2ee::encrypted_content(
            row.mls_kind,
            row.mls_data,
            row.mls_epoch,
            row.sender_device,
        )
        .map(|mut e| {
            e.edit = row.mls_edit;
            e
        }),
        mention_everyone: row.mention_everyone,
        mention_here: row.mention_here,
        mention_roles: row.mention_roles.into_iter().map(sf).collect(),
        attachments: Vec::new(),
    }
}

/// Fills in the attachments of messages.
async fn with_attachments(state: &AppState, mut messages: Vec<Message>) -> ApiResult<Vec<Message>> {
    let ids: Vec<i64> = messages.iter().map(|m| db_id(m.id)).collect();
    let mut found = super::attachments::load_for_messages(state, &ids).await?;
    for m in &mut messages {
        if let Some(list) = found.remove(&db_id(m.id)) {
            m.attachments = list;
        }
    }
    Ok(messages)
}

/// One message as sent to clients, with its attachments.
async fn complete(state: &AppState, row: MessageRow, nonce: Option<String>) -> ApiResult<Message> {
    let mut list = with_attachments(state, vec![to_message(state, row, nonce)]).await?;
    Ok(list.remove(0))
}

/// Loads one message as sent to clients.
pub async fn load_message(
    state: &AppState,
    channel_id: Snowflake,
    message_id: Snowflake,
) -> ApiResult<Message> {
    let row = fetch_message(state, channel_id, message_id).await?;
    complete(state, row, None).await
}

/// Publishes an event to everyone who can see the channel.
fn publish(state: &AppState, access: &ChannelAccess, event: ServerEvent) {
    match access {
        ChannelAccess::Guild { guild_id, .. } => state.bus.publish(Topic::Guild(*guild_id), event),
        ChannelAccess::Dm { participants } => {
            for user in participants {
                state.bus.publish(Topic::User(*user), event.clone());
            }
        }
    }
}

fn validate_content(content: &str) -> ApiResult<String> {
    let trimmed = content.trim();
    if trimmed.is_empty() || trimmed.chars().count() > limits::MESSAGE_MAX {
        return Err(ApiError::bad_request(
            "invalid_content",
            format!("message must be 1-{} characters", limits::MESSAGE_MAX),
        ));
    }
    Ok(trimmed.to_owned())
}

async fn fetch_message(
    state: &AppState,
    channel_id: Snowflake,
    message_id: Snowflake,
) -> ApiResult<MessageRow> {
    sqlx::query_as(&format!(
        "{MESSAGE_SELECT} WHERE m.id = $1 AND m.channel_id = $2"
    ))
    .bind(db_id(message_id))
    .bind(db_id(channel_id))
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("message"))
}

/// Voice channels have no messages (yet).
fn reject_voice(row: &ChannelRow) -> ApiResult<()> {
    if row.kind == KIND_VOICE {
        return Err(ApiError::bad_request(
            "invalid_channel",
            "voice channels have no messages",
        ));
    }
    Ok(())
}

pub async fn history(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
    Query(query): Query<HistoryQuery>,
) -> ApiResult<Json<Vec<Message>>> {
    let (row, access) = channel_access(&state, channel_id, me).await?;
    reject_voice(&row)?;
    access.require(Permissions::READ_HISTORY)?;
    let limit = query
        .limit
        .unwrap_or(limits::HISTORY_LIMIT_DEFAULT)
        .clamp(1, limits::HISTORY_LIMIT_MAX);
    let rows: Vec<MessageRow> = match (query.after, query.before) {
        // Catching up: oldest first.
        (Some(after), before) => {
            sqlx::query_as(&format!(
                "{MESSAGE_SELECT} WHERE m.channel_id = $1 AND m.id > $2 AND m.id < $3
                 ORDER BY m.id ASC LIMIT $4"
            ))
            .bind(db_id(channel_id))
            .bind(db_id(after))
            .bind(before.map(db_id).unwrap_or(i64::MAX))
            .bind(i64::from(limit))
            .fetch_all(&state.db)
            .await?
        }
        (None, before) => {
            sqlx::query_as(&format!(
                "{MESSAGE_SELECT} WHERE m.channel_id = $1 AND m.id < $2 ORDER BY m.id DESC LIMIT $3"
            ))
            .bind(db_id(channel_id))
            .bind(before.map(db_id).unwrap_or(i64::MAX))
            .bind(i64::from(limit))
            .fetch_all(&state.db)
            .await?
        }
    };
    let messages = rows
        .into_iter()
        .map(|r| to_message(&state, r, None))
        .collect();
    Ok(Json(with_attachments(&state, messages).await?))
}

/// `POST /channels/{id}/typing`: tells the others in the channel that I'm
/// typing. Clients send it at most every few seconds; extra calls are
/// accepted but not forwarded.
pub async fn typing(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
) -> ApiResult<StatusCode> {
    let (row, access) = channel_access(&state, channel_id, me).await?;
    reject_voice(&row)?;
    access.require(Permissions::SEND_MESSAGES)?;
    if row.kind == super::KIND_DM && super::privacy::dm_blocked(&state, channel_id).await? {
        return Err(super::privacy::dm_blocked_error());
    }
    let rule = crate::ratelimit::Rule::new(1, 4);
    if state
        .rate_limit(&format!("typing:{me}:{channel_id}"), rule)
        .is_err()
    {
        return Ok(StatusCode::NO_CONTENT);
    }
    let user = super::load_user(&state, me).await?;
    publish(
        &state,
        &access,
        ServerEvent::TypingStart { channel_id, user },
    );
    Ok(StatusCode::NO_CONTENT)
}

pub async fn send(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
    Json(req): Json<SendMessageRequest>,
) -> ApiResult<(StatusCode, Json<Message>)> {
    state.rate_limit(&format!("msg:{me}"), state.config.limits.messages)?;
    let (row, access) = channel_access(&state, channel_id, me).await?;
    reject_voice(&row)?;
    access.require(Permissions::SEND_MESSAGES)?;
    if row.kind == super::KIND_DM && super::privacy::dm_blocked(&state, channel_id).await? {
        return Err(super::privacy::dm_blocked_error());
    }
    if req.nonce.as_ref().is_some_and(|n| n.len() > NONCE_MAX) {
        return Err(ApiError::bad_request("invalid_nonce", "nonce is too long"));
    }
    if row.encrypted {
        // Only ciphertext is accepted: plaintext would defeat encryption.
        let (Some(encrypted), true) = (&req.encrypted, req.content.is_empty()) else {
            return Err(ApiError::bad_request(
                "encryption_required",
                "this channel is end-to-end encrypted",
            ));
        };
        super::attachments::check_sendable(&state, me, channel_id, &encrypted.attachments, true)
            .await?;
        let id = super::e2ee::store_application_message(
            &state,
            channel_id,
            me,
            &encrypted.data,
            encrypted.device_id,
            row.kind == super::KIND_DM,
            encrypted.edit,
        )
        .await?;
        super::attachments::link(&state, id, &encrypted.attachments).await?;
        super::read_states::mark_read(&state, me, channel_id, id).await?;
        let row = fetch_message(&state, channel_id, id).await?;
        let message = complete(&state, row, req.nonce).await?;
        publish(&state, &access, ServerEvent::MessageCreate(message.clone()));
        return Ok((StatusCode::CREATED, Json(message)));
    }
    if req.encrypted.is_some() {
        return Err(ApiError::bad_request(
            "not_encrypted",
            "this channel is not end-to-end encrypted",
        ));
    }
    super::attachments::check_sendable(&state, me, channel_id, &req.attachments, false).await?;
    // A message may be just files.
    let content = if !req.attachments.is_empty() && req.content.trim().is_empty() {
        String::new()
    } else {
        validate_content(&req.content)?
    };

    let id = state.ids.next();
    sqlx::query(
        "INSERT INTO messages (id, channel_id, author_id, content) VALUES ($1, $2, $3, $4)",
    )
    .bind(db_id(id))
    .bind(db_id(channel_id))
    .bind(db_id(me))
    .bind(&content)
    .execute(&state.db)
    .await?;
    super::attachments::link(&state, id, &req.attachments).await?;
    super::read_states::store_mentions(&state, &access, channel_id, id, me, &content).await?;
    // Writing in a channel means having read it.
    super::read_states::mark_read(&state, me, channel_id, id).await?;
    let row = fetch_message(&state, channel_id, id).await?;
    let message = complete(&state, row, req.nonce).await?;
    publish(&state, &access, ServerEvent::MessageCreate(message.clone()));
    Ok((StatusCode::CREATED, Json(message)))
}

pub async fn edit(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((channel_id, message_id)): Path<(Snowflake, Snowflake)>,
    Json(req): Json<EditMessageRequest>,
) -> ApiResult<Json<Message>> {
    let (row, access) = channel_access(&state, channel_id, me).await?;
    let existing = fetch_message(&state, channel_id, message_id).await?;
    if sf(existing.author_id) != me {
        return Err(ApiError::forbidden());
    }
    if row.encrypted || existing.mls_kind.is_some() {
        // Edits of encrypted messages are new encrypted messages.
        return Err(ApiError::bad_request(
            "encryption_required",
            "encrypted messages are edited by sending an edit message",
        ));
    }
    let content = validate_content(&req.content)?;
    sqlx::query("UPDATE messages SET content = $2, edited_at = now() WHERE id = $1")
        .bind(db_id(message_id))
        .bind(&content)
        .execute(&state.db)
        .await?;
    super::read_states::store_mentions(&state, &access, channel_id, message_id, me, &content)
        .await?;
    let row = fetch_message(&state, channel_id, message_id).await?;
    let message = complete(&state, row, None).await?;
    publish(&state, &access, ServerEvent::MessageUpdate(message.clone()));
    Ok(Json(message))
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((channel_id, message_id)): Path<(Snowflake, Snowflake)>,
) -> ApiResult<StatusCode> {
    let (_, access) = channel_access(&state, channel_id, me).await?;
    let existing = fetch_message(&state, channel_id, message_id).await?;
    if existing.mls_kind == Some(super::e2ee::MLS_COMMIT) {
        // Every device needs every commit to keep up with the group.
        return Err(ApiError::not_found("message"));
    }
    if sf(existing.author_id) != me {
        // Only moderators may delete other people's messages, never in DMs.
        match &access {
            ChannelAccess::Guild { access, .. } => {
                access.require(Permissions::MANAGE_MESSAGES)?;
            }
            ChannelAccess::Dm { .. } => return Err(ApiError::forbidden()),
        }
    }
    sqlx::query("DELETE FROM messages WHERE id = $1")
        .bind(db_id(message_id))
        .execute(&state.db)
        .await?;
    publish(
        &state,
        &access,
        ServerEvent::MessageDelete {
            id: message_id,
            channel_id,
        },
    );
    if let (true, ChannelAccess::Guild { guild_id, .. }) = (sf(existing.author_id) != me, &access) {
        let author = existing.author_id.to_string();
        crate::audit::record(
            &state,
            *guild_id,
            me,
            crate::audit::action::MESSAGE_DELETE,
            Some(message_id),
            &[("channel", &channel_id.to_string()), ("author", &author)],
        )
        .await;
    }
    Ok(StatusCode::NO_CONTENT)
}
