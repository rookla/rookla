//! Messages in guild channels and DMs.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{
    limits, EditMessageRequest, HistoryQuery, Message, MessageKind, SearchQuery, SendMessageRequest,
};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::{Permissions, Snowflake};
use sqlx::{AssertSqlSafe, PgConnection, PgExecutor};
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
    frame_hash: Option<String>,
    nameplate_hash: Option<String>,
    mls_kind: Option<i16>,
    mls_data: Option<String>,
    mls_epoch: Option<i64>,
    sender_device: Option<i64>,
    mls_edit: bool,
    franking_tag: Option<String>,
    mention_everyone: bool,
    mention_here: bool,
    mention_roles: Vec<i64>,
    kind: i16,
}

/// `messages.kind` values.
const KIND_DEFAULT: i16 = 0;
const KIND_MEMBER_JOIN: i16 = 1;

fn message_kind(kind: i16) -> MessageKind {
    match kind {
        KIND_MEMBER_JOIN => MessageKind::MemberJoin,
        _ => MessageKind::Default,
    }
}

const MESSAGE_SELECT: &str = "SELECT m.id, m.channel_id, m.content, m.created_at, m.edited_at,
            u.id AS author_id, u.username, u.home_server, u.display_name, u.avatar_hash,
            u.frame_hash, u.nameplate_hash,
            m.mls_kind, m.mls_data, m.mls_epoch, m.sender_device, m.mls_edit, m.franking_tag,
            m.mention_everyone, m.mention_here, m.mention_roles, m.kind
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
            frame_hash: row.frame_hash,
            nameplate_hash: row.nameplate_hash,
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
            e.franking_tag = row.franking_tag;
            e
        }),
        mention_everyone: row.mention_everyone,
        mention_here: row.mention_here,
        mention_roles: row.mention_roles.into_iter().map(sf).collect(),
        attachments: Vec::new(),
        kind: message_kind(row.kind),
    }
}

/// Fills in the attachments of messages.
async fn with_attachments(
    db: impl PgExecutor<'_>,
    mut messages: Vec<Message>,
) -> ApiResult<Vec<Message>> {
    let ids: Vec<i64> = messages.iter().map(|m| db_id(m.id)).collect();
    let mut found = super::attachments::load_for_messages(db, &ids).await?;
    for m in &mut messages {
        if let Some(list) = found.remove(&db_id(m.id)) {
            m.attachments = list;
        }
    }
    Ok(messages)
}

/// One message as sent to clients, with its attachments.
pub async fn load_complete(
    state: &AppState,
    conn: &mut PgConnection,
    channel_id: Snowflake,
    message_id: Snowflake,
    nonce: Option<String>,
) -> ApiResult<Message> {
    let row = fetch_message(&mut *conn, channel_id, message_id).await?;
    let mut list = with_attachments(conn, vec![to_message(state, row, nonce)]).await?;
    Ok(list.remove(0))
}

/// Loads one message as sent to clients.
pub async fn load_message(
    state: &AppState,
    channel_id: Snowflake,
    message_id: Snowflake,
) -> ApiResult<Message> {
    let mut conn = state.db.acquire().await?;
    load_complete(state, &mut conn, channel_id, message_id, None).await
}

/// Publishes an event to everyone who can see the channel (DM participants
/// who closed it too: their clients ignore it).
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
    db: impl PgExecutor<'_>,
    channel_id: Snowflake,
    message_id: Snowflake,
) -> ApiResult<MessageRow> {
    sqlx::query_as(AssertSqlSafe(format!(
        "{MESSAGE_SELECT} WHERE m.id = $1 AND m.channel_id = $2"
    )))
    .bind(db_id(message_id))
    .bind(db_id(channel_id))
    .fetch_optional(db)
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

/// Whether the user may write in the channel now.
async fn require_sendable(
    state: &AppState,
    row: &ChannelRow,
    access: &ChannelAccess,
) -> ApiResult<()> {
    reject_voice(row)?;
    access.require(Permissions::SEND_MESSAGES)?;
    if row.kind == super::KIND_DM && super::privacy::dm_blocked(state, sf(row.id)).await? {
        return Err(super::privacy::dm_blocked_error());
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
            sqlx::query_as(AssertSqlSafe(format!(
                "{MESSAGE_SELECT} WHERE m.channel_id = $1 AND m.id > $2 AND m.id < $3
                 ORDER BY m.id ASC LIMIT $4"
            )))
            .bind(db_id(channel_id))
            .bind(db_id(after))
            .bind(before.map(db_id).unwrap_or(i64::MAX))
            .bind(i64::from(limit))
            .fetch_all(&state.db)
            .await?
        }
        (None, before) => {
            sqlx::query_as(AssertSqlSafe(format!(
                "{MESSAGE_SELECT} WHERE m.channel_id = $1 AND m.id < $2 ORDER BY m.id DESC LIMIT $3"
            )))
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
    Ok(Json(with_attachments(&state.db, messages).await?))
}

/// `GET /channels/{id}/mls/commits?after=&limit=`: the commits of an
/// encrypted channel, oldest first. Unlike the history it doesn't need
/// READ_HISTORY: without the commits a member can't follow the group and
/// read what is written from now on.
pub async fn commits(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
    Query(query): Query<rookla_proto::e2ee::CommitsQuery>,
) -> ApiResult<Json<Vec<Message>>> {
    channel_access(&state, channel_id, me).await?;
    let limit = query
        .limit
        .unwrap_or(limits::HISTORY_LIMIT_DEFAULT)
        .clamp(1, limits::HISTORY_LIMIT_MAX);
    let rows: Vec<MessageRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{MESSAGE_SELECT} WHERE m.channel_id = $1 AND m.id > $2 AND m.mls_kind = $3
           AND ($5::BIGINT IS NULL OR m.mls_epoch = $5)
         ORDER BY m.id ASC LIMIT $4"
    )))
    .bind(db_id(channel_id))
    .bind(query.after.map(db_id).unwrap_or(0))
    .bind(super::e2ee::MLS_COMMIT)
    .bind(i64::from(limit))
    .bind(query.epoch.map(|e| e as i64))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| to_message(&state, r, None))
            .collect(),
    ))
}

/// Splits a search query into words and `"quoted phrases"`, as escaped
/// `ILIKE` patterns. Duplicates and empty parts are dropped.
pub(crate) fn search_patterns(q: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    for (i, part) in q.split('"').enumerate() {
        // Odd parts were inside quotes.
        let parts: Vec<&str> = if i % 2 == 1 {
            vec![part.trim()]
        } else {
            part.split_whitespace().collect()
        };
        for term in parts {
            let term = term.to_lowercase();
            if !term.is_empty() && !terms.contains(&term) {
                terms.push(term);
            }
        }
    }
    terms
        .into_iter()
        .map(|t| {
            let mut pattern = String::with_capacity(t.len() + 2);
            pattern.push('%');
            for c in t.chars() {
                if matches!(c, '%' | '_' | '\\') {
                    pattern.push('\\');
                }
                pattern.push(c);
            }
            pattern.push('%');
            pattern
        })
        .collect()
}

/// `GET /guilds/{id}/messages/search`: messages in the guild's unencrypted
/// channels the caller may read. Encrypted channels can only be searched
/// on the client.
pub async fn search(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Query(query): Query<SearchQuery>,
) -> ApiResult<Json<Vec<Message>>> {
    state.rate_limit(&format!("search:{me}"), crate::ratelimit::Rule::new(10, 20))?;
    let access = super::guild_access(&state.db, guild_id, me).await?;
    if query.q.chars().count() > limits::SEARCH_QUERY_MAX {
        return Err(ApiError::bad_request(
            "invalid_query",
            format!(
                "search query must be at most {} characters",
                limits::SEARCH_QUERY_MAX
            ),
        ));
    }
    let patterns = search_patterns(&query.q);
    if patterns.len() > limits::SEARCH_TERMS_MAX {
        return Err(ApiError::bad_request(
            "invalid_query",
            format!(
                "search query may have at most {} words",
                limits::SEARCH_TERMS_MAX
            ),
        ));
    }
    if patterns.is_empty() && query.author_id.is_none() {
        return Err(ApiError::bad_request(
            "invalid_query",
            "search query is empty",
        ));
    }
    let channels: Vec<i64> = super::visible_channels(&state, guild_id, me, access)
        .await?
        .into_iter()
        .filter(|c| {
            c.kind == rookla_proto::api::ChannelKind::Text
                && !c.encrypted
                && c.my_permissions
                    .is_some_and(|p| p.has(Permissions::READ_HISTORY))
                && query.channel_id.is_none_or(|id| id == c.id)
        })
        .map(|c| db_id(c.id))
        .collect();
    if channels.is_empty() {
        return Ok(Json(Vec::new()));
    }
    let limit = query
        .limit
        .unwrap_or(limits::SEARCH_LIMIT_DEFAULT)
        .clamp(1, limits::SEARCH_LIMIT_MAX);
    // Every word must occur in the text or in a file name.
    let mut sql = format!(
        "{MESSAGE_SELECT} WHERE m.channel_id = ANY($1) AND m.mls_kind IS NULL AND m.id < $2
         AND ($3::BIGINT IS NULL OR m.author_id = $3) AND m.kind = {KIND_DEFAULT}"
    );
    for i in 0..patterns.len() {
        let n = i + 5;
        sql.push_str(&format!(
            " AND (m.content ILIKE ${n} OR m.id IN (
                 SELECT a.message_id FROM attachments a
                 WHERE NOT a.encrypted AND a.message_id IS NOT NULL AND a.filename ILIKE ${n}))"
        ));
    }
    sql.push_str(" ORDER BY m.id DESC LIMIT $4");
    let mut q = sqlx::query_as::<_, MessageRow>(AssertSqlSafe(sql))
        .bind(&channels)
        .bind(query.before.map(db_id).unwrap_or(i64::MAX))
        .bind(query.author_id.map(db_id))
        .bind(i64::from(limit));
    for p in &patterns {
        q = q.bind(p);
    }
    let rows = q.fetch_all(&state.db).await?;
    let messages = rows
        .into_iter()
        .map(|r| to_message(&state, r, None))
        .collect();
    Ok(Json(with_attachments(&state.db, messages).await?))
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
    require_sendable(&state, &row, &access).await?;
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
    require_sendable(&state, &row, &access).await?;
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
        let mut tx = state.db.begin().await?;
        // Before the attachments: the first attempt has sent them already.
        if let Some(sent) = already_sent(&state, &mut tx, me, channel_id, &req.nonce).await? {
            return Ok((StatusCode::OK, Json(sent)));
        }
        super::attachments::check_sendable(&mut tx, me, channel_id, &encrypted.attachments, true)
            .await?;
        let id = super::e2ee::store_application_message(
            &state,
            &mut tx,
            channel_id,
            me,
            encrypted,
            row.kind == super::KIND_DM,
        )
        .await?;
        super::attachments::link(&mut tx, id, &encrypted.attachments).await?;
        super::read_states::mark_read(&mut *tx, me, channel_id, id).await?;
        let message = finish_send(&state, tx, &access, me, channel_id, id, req.nonce).await?;
        return Ok((StatusCode::CREATED, Json(message)));
    }
    if req.encrypted.is_some() {
        return Err(ApiError::bad_request(
            "not_encrypted",
            "this channel is not end-to-end encrypted",
        ));
    }
    // A message may be just files.
    let content = if !req.attachments.is_empty() && req.content.trim().is_empty() {
        String::new()
    } else {
        validate_content(&req.content)?
    };

    // All or nothing: a failed step must not leave a message that the
    // sender sees as failed (and resends) but others find in the history.
    let mut tx = state.db.begin().await?;
    if let Some(sent) = already_sent(&state, &mut tx, me, channel_id, &req.nonce).await? {
        return Ok((StatusCode::OK, Json(sent)));
    }
    super::attachments::check_sendable(&mut tx, me, channel_id, &req.attachments, false).await?;
    lock_log(&mut tx, db_id(channel_id)).await?;
    let id = state.ids.next();
    sqlx::query(
        "INSERT INTO messages (id, channel_id, author_id, content) VALUES ($1, $2, $3, $4)",
    )
    .bind(db_id(id))
    .bind(db_id(channel_id))
    .bind(db_id(me))
    .bind(&content)
    .execute(&mut *tx)
    .await?;
    super::attachments::link(&mut tx, id, &req.attachments).await?;
    super::read_states::store_mentions(&state, &mut tx, &access, channel_id, id, me, &content)
        .await?;
    // Writing in a channel means having read it.
    super::read_states::mark_read(&mut *tx, me, channel_id, id).await?;
    let message = finish_send(&state, tx, &access, me, channel_id, id, req.nonce).await?;
    Ok((StatusCode::CREATED, Json(message)))
}

/// The message an earlier request with the same nonce stored: the sender
/// repeats a request whose answer got lost. Repeats that overlap wait for
/// each other.
async fn already_sent(
    state: &AppState,
    tx: &mut PgConnection,
    me: Snowflake,
    channel_id: Snowflake,
    nonce: &Option<String>,
) -> ApiResult<Option<Message>> {
    let Some(nonce) = nonce.as_deref().filter(|n| !n.is_empty()) else {
        return Ok(None);
    };
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("nonce:{me}:{channel_id}:{nonce}"))
        .execute(&mut *tx)
        .await?;
    let sent: Option<i64> = sqlx::query_scalar(
        "SELECT message_id FROM message_nonces
         WHERE author_id = $1 AND channel_id = $2 AND nonce = $3",
    )
    .bind(db_id(me))
    .bind(db_id(channel_id))
    .bind(nonce)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(sent) = sent else {
        return Ok(None);
    };
    load_complete(state, tx, channel_id, sf(sent), Some(nonce.to_owned()))
        .await
        .map(Some)
}

/// Taken before a message gets its id, until it is stored: messages of a
/// channel appear in the order of their ids, or read markers and paging
/// would skip one that is stored late. (Encrypted ones lock their group.)
async fn lock_log(tx: &mut PgConnection, channel_id: i64) -> ApiResult<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("log:{channel_id}"))
        .execute(tx)
        .await?;
    Ok(())
}

/// Commits a new message and tells everyone. Whatever can fail comes before
/// the commit, so a stored message is never reported as failed.
async fn finish_send(
    state: &Arc<AppState>,
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    access: &ChannelAccess,
    me: Snowflake,
    channel_id: Snowflake,
    id: Snowflake,
    nonce: Option<String>,
) -> ApiResult<Message> {
    if let Some(nonce) = nonce.as_deref().filter(|n| !n.is_empty()) {
        sqlx::query(
            "INSERT INTO message_nonces (author_id, channel_id, nonce, message_id)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(db_id(me))
        .bind(db_id(channel_id))
        .bind(nonce)
        .bind(db_id(id))
        .execute(&mut *tx)
        .await?;
    }
    let message = load_complete(state, &mut tx, channel_id, id, nonce).await?;
    tx.commit().await?;
    if let Err(err) = reveal(state, access, channel_id).await {
        tracing::warn!(error = %err.message, %channel_id, "failed to reopen a closed DM");
    }
    publish(state, access, ServerEvent::MessageCreate(message.clone()));
    crate::push::notify::message_created(state, access, &message);
    Ok(message)
}

/// Forgets nonces nobody will repeat any more, and old join notices.
pub async fn forget_nonces(state: &AppState) -> ApiResult<u64> {
    sqlx::query("DELETE FROM join_notices WHERE created_at < now() - interval '1 day'")
        .execute(&state.db)
        .await?;
    Ok(
        sqlx::query("DELETE FROM message_nonces WHERE created_at < now() - interval '1 day'")
            .execute(&state.db)
            .await?
            .rows_affected(),
    )
}

/// Posts the notice that `user` joined the guild to its system channel, if
/// it has one (and it isn't encrypted: notices are plaintext), with the
/// guild's welcome message as it is now. Runs in the
/// join's transaction; returns the new message's channel and id. Not again
/// within a day for the same user, so leaving and rejoining can't flood
/// the channel.
pub async fn insert_member_join(
    state: &AppState,
    tx: &mut sqlx::PgConnection,
    guild_id: i64,
    user: Snowflake,
) -> ApiResult<Option<(Snowflake, Snowflake)>> {
    let due = sqlx::query(
        "INSERT INTO join_notices (guild_id, user_id)
         SELECT g.id, $2 FROM guilds g WHERE g.id = $1 AND g.system_channel_id IS NOT NULL
         ON CONFLICT (guild_id, user_id) DO UPDATE SET created_at = now()
         WHERE join_notices.created_at < now() - interval '1 day'",
    )
    .bind(guild_id)
    .bind(db_id(user))
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if due == 0 {
        return Ok(None);
    }
    let system: Option<i64> =
        sqlx::query_scalar("SELECT system_channel_id FROM guilds WHERE id = $1")
            .bind(guild_id)
            .fetch_one(&mut *tx)
            .await?;
    if let Some(system) = system {
        lock_log(tx, system).await?;
    }
    let id = state.ids.next();
    let channel: Option<i64> = sqlx::query_scalar(
        "INSERT INTO messages (id, channel_id, author_id, content, kind)
         SELECT $1, c.id, $3, COALESCE(g.welcome_message, ''), $4 FROM guilds g
         JOIN channels c ON c.id = g.system_channel_id AND c.kind = $5 AND NOT c.encrypted
         WHERE g.id = $2
         RETURNING channel_id",
    )
    .bind(db_id(id))
    .bind(guild_id)
    .bind(db_id(user))
    .bind(KIND_MEMBER_JOIN)
    .bind(super::KIND_TEXT)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(channel.map(|c| (sf(c), id)))
}

/// A new message brings a DM back for participants who closed it.
async fn reveal(state: &AppState, access: &ChannelAccess, channel_id: Snowflake) -> ApiResult<()> {
    if matches!(access, ChannelAccess::Dm { .. }) {
        super::users::reveal_dm(state, channel_id, None).await?;
    }
    Ok(())
}

pub async fn edit(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((channel_id, message_id)): Path<(Snowflake, Snowflake)>,
    Json(req): Json<EditMessageRequest>,
) -> ApiResult<Json<Message>> {
    state.rate_limit(&format!("msg:{me}"), state.config.limits.messages)?;
    let (row, access) = channel_access(&state, channel_id, me).await?;
    let existing = fetch_message(&state.db, channel_id, message_id).await?;
    if sf(existing.author_id) != me || existing.kind != KIND_DEFAULT {
        return Err(ApiError::forbidden());
    }
    if row.encrypted || existing.mls_kind.is_some() {
        // Edits of encrypted messages are new encrypted messages.
        return Err(ApiError::bad_request(
            "encryption_required",
            "encrypted messages are edited by sending an edit message",
        ));
    }
    // Editing is writing: not after losing the right to, and not as a way
    // around a block.
    require_sendable(&state, &row, &access).await?;
    let content = validate_content(&req.content)?;
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE messages SET content = $2, edited_at = now() WHERE id = $1")
        .bind(db_id(message_id))
        .bind(&content)
        .execute(&mut *tx)
        .await?;
    super::read_states::store_mentions(
        &state, &mut tx, &access, channel_id, message_id, me, &content,
    )
    .await?;
    let message = load_complete(&state, &mut tx, channel_id, message_id, None).await?;
    tx.commit().await?;
    publish(&state, &access, ServerEvent::MessageUpdate(message.clone()));
    Ok(Json(message))
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((channel_id, message_id)): Path<(Snowflake, Snowflake)>,
) -> ApiResult<StatusCode> {
    let (_, access) = channel_access(&state, channel_id, me).await?;
    let existing = fetch_message(&state.db, channel_id, message_id).await?;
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

#[cfg(test)]
mod tests {
    use super::search_patterns;

    #[test]
    fn splits_words_and_phrases() {
        assert_eq!(
            search_patterns(r#"Hello  "big World" hello 100%_x\"#),
            vec!["%hello%", "%big world%", r"%100\%\_x\\%"]
        );
        assert!(search_patterns(r#"  "" "#).is_empty());
    }
}
