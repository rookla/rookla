//! File attachments.
//!
//! Flow: the client uploads a file to a channel (`POST
//! /channels/{id}/attachments`, raw body), gets an [`Attachment`] back and
//! sends its id with a message. Unsent uploads are removed after an hour.
//! In encrypted channels the client uploads ciphertext and puts the key into
//! the encrypted message; the server never sees the file.
//!
//! Safety: files are only ever served for download (`Content-Disposition:
//! attachment`, `application/octet-stream`), except images whose type was
//! detected from their bytes; always with `nosniff` and a sandboxing CSP,
//! so an uploaded HTML page can never run as part of the server's origin.
//!
//! Lifetime: senders may ask for an expiry and the operator can cap it
//! (`ROOKLA_ATTACHMENT_MAX_AGE`). A background task deletes expired blobs
//! (the row stays, marked `expired`) and blobs of deleted messages.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rookla_proto::api::{
    limits, Attachment, MediaQuery, MediaUrl, OwnAttachment, OwnAttachmentQuery, UploadLimits,
    UploadQuery,
};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::{Permissions, Snowflake};
use sqlx::{AssertSqlSafe, PgConnection};
use time::OffsetDateTime;

use super::{channel_access, ChannelAccess, KIND_DM, KIND_VOICE};
use crate::auth::tokens::MEDIA_TOKEN_TTL;
use crate::auth::{AuthSession, AuthUser};
use crate::error::{strip_bidi_overrides, ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, sf, AppState};

/// Uploads that are never sent are removed after this long.
const UNSENT_TTL_SECS: i64 = 3600;
/// Shortest expiry a sender can ask for.
const MIN_EXPIRY_SECS: u64 = 60;
const CLEANUP_INTERVAL: Duration = Duration::from_secs(60);
const CLEANUP_BATCH: i64 = 500;

pub fn key(id: i64) -> String {
    format!("attachments/{id}")
}

#[derive(sqlx::FromRow)]
pub struct AttachmentRow {
    pub id: i64,
    pub channel_id: i64,
    pub uploader_id: i64,
    pub message_id: Option<i64>,
    pub linked: bool,
    pub filename: String,
    pub size: i64,
    pub content_type: String,
    pub encrypted: bool,
    pub expires_at: Option<OffsetDateTime>,
    pub deleted: bool,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub thumbnail: bool,
}

const COLUMNS: &str = "id, channel_id, uploader_id, message_id, linked, filename, size, \
                       content_type, encrypted, expires_at, deleted, width, height, thumbnail";

pub fn thumbnail_key(id: i64) -> String {
    format!("thumbnails/{id}")
}

impl AttachmentRow {
    fn expired(&self) -> bool {
        self.deleted
            || self
                .expires_at
                .is_some_and(|t| t <= OffsetDateTime::now_utc())
    }

    pub fn to_attachment(&self) -> Attachment {
        Attachment {
            id: sf(self.id),
            filename: self.filename.clone(),
            size: self.size.max(0) as u64,
            content_type: self.content_type.clone(),
            encrypted: self.encrypted,
            expires_at: self.expires_at,
            expired: self.expired(),
            width: self.width.and_then(|w| u32::try_from(w).ok()),
            height: self.height.and_then(|h| u32::try_from(h).ok()),
            thumbnail: self.thumbnail && !self.expired(),
        }
    }
}

/// Storage used by a user's live attachments.
pub async fn used_bytes(state: &AppState, user: Snowflake) -> ApiResult<u64> {
    let mut conn = state.db.acquire().await?;
    used_bytes_on(&mut conn, user).await
}

async fn used_bytes_on(conn: &mut PgConnection, user: Snowflake) -> ApiResult<u64> {
    let mine: i64 = sqlx::query_scalar(
        "SELECT coalesce(sum(size), 0)::BIGINT FROM attachments
         WHERE uploader_id = $1 AND NOT deleted",
    )
    .bind(db_id(user))
    .fetch_one(conn)
    .await?;
    Ok(mine.max(0) as u64)
}

/// The quota of a user: an operator's override (stored as bytes, `-1` =
/// no limit) or the server default. `None` = no limit.
pub fn effective_quota(state: &AppState, stored: Option<i64>) -> Option<u64> {
    match stored {
        None => state.config.uploads.user_quota,
        Some(q) if q < 0 => None,
        Some(q) => Some(q as u64),
    }
}

async fn user_quota(state: &AppState, user: Snowflake) -> ApiResult<Option<u64>> {
    let mut conn = state.db.acquire().await?;
    user_quota_on(&mut conn, state, user).await
}

async fn user_quota_on(
    conn: &mut PgConnection,
    state: &AppState,
    user: Snowflake,
) -> ApiResult<Option<u64>> {
    let stored: Option<i64> = sqlx::query_scalar("SELECT storage_quota FROM users WHERE id = $1")
        .bind(db_id(user))
        .fetch_optional(conn)
        .await?
        .flatten();
    Ok(effective_quota(state, stored))
}

/// Serializes quota checks with the inserts that use them up: the user's
/// lock, then (if the server has a total quota) the server-wide one, always
/// in this order. Both end with the transaction.
async fn lock_quota(conn: &mut PgConnection, state: &AppState, user: Snowflake) -> ApiResult<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("upload-quota:{user}"))
        .execute(&mut *conn)
        .await?;
    if state.config.uploads.total_quota.is_some() {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('upload-quota'))")
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Fails if `extra` more bytes would exceed the user's or the server's quota.
///
/// Only final when run under [`lock_quota`] in the transaction that then
/// stores the attachment; otherwise concurrent uploads can each see the
/// same free space.
async fn check_quota(
    conn: &mut PgConnection,
    state: &AppState,
    user: Snowflake,
    extra: u64,
) -> ApiResult<()> {
    let over = match user_quota_on(conn, state, user).await? {
        Some(q) => used_bytes_on(conn, user).await?.saturating_add(extra) > q,
        None => false,
    };
    if over {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "quota_exceeded",
            "you have used up your storage on this server",
        ));
    }
    if let Some(q) = state.config.uploads.total_quota {
        let total: i64 = sqlx::query_scalar(
            "SELECT coalesce(sum(size), 0)::BIGINT FROM attachments WHERE NOT deleted",
        )
        .fetch_one(conn)
        .await?;
        if (total.max(0) as u64).saturating_add(extra) > q {
            return Err(ApiError::new(
                StatusCode::INSUFFICIENT_STORAGE,
                "storage_full",
                "this server has no storage left for files",
            ));
        }
    }
    Ok(())
}

/// Attachments of the given messages, by message id.
pub async fn load_for_messages(
    db: impl sqlx::PgExecutor<'_>,
    message_ids: &[i64],
) -> ApiResult<HashMap<i64, Vec<Attachment>>> {
    let mut out: HashMap<i64, Vec<Attachment>> = HashMap::new();
    if message_ids.is_empty() {
        return Ok(out);
    }
    let rows: Vec<AttachmentRow> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM attachments WHERE message_id = ANY($1) ORDER BY id"
    )))
    .bind(message_ids)
    .fetch_all(db)
    .await?;
    for row in rows {
        if let Some(m) = row.message_id {
            out.entry(m).or_default().push(row.to_attachment());
        }
    }
    Ok(out)
}

fn bad(code: &'static str, message: &str) -> ApiError {
    ApiError::bad_request(code, message.to_owned())
}

/// Checks that `ids` are unsent uploads of `me` in `channel_id` that fit
/// the channel (encrypted or not).
pub async fn check_sendable(
    tx: &mut sqlx::PgConnection,
    me: Snowflake,
    channel_id: Snowflake,
    ids: &[Snowflake],
    encrypted_channel: bool,
) -> ApiResult<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let max = if encrypted_channel {
        limits::ATTACHMENTS_PER_ENCRYPTED_MESSAGE
    } else {
        limits::ATTACHMENTS_PER_MESSAGE
    };
    if ids.len() > max {
        return Err(bad("too_many_attachments", "too many attachments"));
    }
    let mut unique: Vec<i64> = ids.iter().copied().map(db_id).collect();
    unique.sort_unstable();
    unique.dedup();
    let usable: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM attachments
         WHERE id = ANY($1) AND uploader_id = $2 AND channel_id = $3
           AND NOT linked AND NOT deleted AND encrypted = $4
           AND (expires_at IS NULL OR expires_at > now())",
    )
    .bind(&unique)
    .bind(db_id(me))
    .bind(db_id(channel_id))
    .bind(encrypted_channel)
    .fetch_one(tx)
    .await?;
    if usable != unique.len() as i64 || unique.len() != ids.len() {
        return Err(bad(
            "invalid_attachment",
            "unknown or already sent attachment",
        ));
    }
    Ok(())
}

/// Attaches checked uploads to a message.
///
/// Runs in the transaction storing the message. Fails if one of the files
/// was linked by a concurrent send since [`check_sendable`], so the caller
/// rolls back instead of storing a message without it.
pub async fn link(
    conn: &mut sqlx::PgConnection,
    message_id: Snowflake,
    ids: &[Snowflake],
) -> ApiResult<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let ids: Vec<i64> = ids.iter().copied().map(db_id).collect();
    let linked = sqlx::query(
        "UPDATE attachments SET message_id = $1, linked = true
         WHERE id = ANY($2) AND NOT linked AND NOT deleted",
    )
    .bind(db_id(message_id))
    .bind(&ids)
    .execute(conn)
    .await?
    .rows_affected();
    if linked != ids.len() as u64 {
        return Err(bad(
            "invalid_attachment",
            "unknown or already sent attachment",
        ));
    }
    Ok(())
}

/// Makes a client-supplied file name safe to store and to show.
pub fn clean_filename(raw: &str) -> String {
    let cleaned: String = strip_bidi_overrides(raw)
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '"') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.').trim();
    let name: String = trimmed.chars().take(limits::FILENAME_MAX).collect();
    if name.is_empty() {
        "file".to_owned()
    } else {
        name
    }
}

/// A declared MIME type if it looks like one, else a generic type.
fn clean_content_type(declared: Option<&str>) -> String {
    let t = declared
        .and_then(|v| v.split(';').next())
        .map(|v| v.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let valid = t.len() <= 100
        && t.split_once('/').is_some_and(|(a, b)| {
            !a.is_empty()
                && !b.is_empty()
                && t.bytes().all(|c| c.is_ascii_alphanumeric() || b".+-/".contains(&c))
        })
        // Images are only labelled as such when their bytes say so.
        && !t.starts_with("image/");
    if valid {
        t
    } else {
        "application/octet-stream".to_owned()
    }
}

pub fn expiry(requested: Option<u64>, max: Option<Duration>) -> Option<OffsetDateTime> {
    let requested = requested.map(|s| s.max(MIN_EXPIRY_SECS));
    let max = max.map(|d| d.as_secs());
    let secs = match (requested, max) {
        (Some(r), Some(m)) => r.min(m),
        (Some(r), None) => r,
        (None, Some(m)) => m,
        (None, None) => return None,
    };
    // Clamp absurd values instead of overflowing.
    Some(OffsetDateTime::now_utc() + Duration::from_secs(secs.min(100 * 365 * 86_400)))
}

/// `GET /attachments/limits`
pub async fn upload_limits(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<UploadLimits>> {
    let c = &state.config.uploads;
    Ok(Json(UploadLimits {
        max_bytes: c.max_bytes,
        max_age_secs: c.max_age.map(|d| d.as_secs()),
        avatar_max_bytes: c.avatar_max_bytes,
        quota_bytes: user_quota(&state, me).await?,
        used_bytes: used_bytes(&state, me).await?,
    }))
}

/// Uploads (of any kind) a user may have running at once (the apps send one after the
/// other).
const PARALLEL_UPLOADS: u32 = 4;

static RUNNING_UPLOADS: std::sync::LazyLock<std::sync::Mutex<HashMap<Snowflake, u32>>> =
    std::sync::LazyLock::new(Default::default);

/// One running upload of a user, until dropped.
pub(super) struct UploadSlot(Snowflake);

impl UploadSlot {
    pub(super) fn take(user: Snowflake) -> ApiResult<Self> {
        let mut running = RUNNING_UPLOADS.lock().unwrap_or_else(|e| e.into_inner());
        let count = running.entry(user).or_insert(0);
        if *count >= PARALLEL_UPLOADS {
            return Err(ApiError::rate_limited(std::time::Duration::from_secs(5)));
        }
        *count += 1;
        Ok(Self(user))
    }
}

impl Drop for UploadSlot {
    fn drop(&mut self) {
        let mut running = RUNNING_UPLOADS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = running.get_mut(&self.0) {
            *count -= 1;
            if *count == 0 {
                running.remove(&self.0);
            }
        }
    }
}

/// `POST /channels/{id}/attachments?filename=&expires_in=&encrypted=`
pub async fn upload(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
    Query(query): Query<UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<(StatusCode, Json<Attachment>)> {
    state.rate_limit(&format!("upload:{me}"), state.config.limits.uploads)?;
    let (row, access) = channel_access(&state, channel_id, me).await?;
    if row.kind == KIND_VOICE {
        return Err(bad("invalid_channel", "voice channels have no messages"));
    }
    access.require(Permissions::SEND_MESSAGES)?;
    access.require(Permissions::ATTACH_FILES)?;
    if row.kind == KIND_DM && super::privacy::dm_blocked(&state, channel_id).await? {
        return Err(super::privacy::dm_blocked_error());
    }
    if row.encrypted != query.encrypted {
        return Err(if row.encrypted {
            bad(
                "encryption_required",
                "files in this channel must be encrypted",
            )
        } else {
            bad("not_encrypted", "this channel is not end-to-end encrypted")
        });
    }

    let max = state.config.uploads.max_bytes;
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|len| len > max) {
        return Err(too_large(max));
    }
    // Files are held in memory while they arrive.
    let _slot = UploadSlot::take(me)?;
    // Early rejection only; the binding check runs with the insert below.
    {
        let mut conn = state.db.acquire().await?;
        check_quota(&mut conn, &state, me, declared.unwrap_or(0)).await?;
    }
    let data: Bytes = axum::body::to_bytes(body, max as usize)
        .await
        .map_err(|_| too_large(max))?;
    if data.is_empty() {
        return Err(bad("empty_file", "the file is empty"));
    }

    let sniffed = (!query.encrypted)
        .then(|| crate::previews::sniff_image(&data))
        .flatten();
    // Location and camera details must not leave with the photo.
    let data = match sniffed.and_then(|_| crate::metadata::strip(&data)) {
        Some(clean) => Bytes::from(clean),
        None => data,
    };
    let content_type = if query.encrypted {
        "application/octet-stream".to_owned()
    } else if let Some(image) = sniffed {
        image.to_owned()
    } else {
        clean_content_type(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
        )
    };
    let info = match sniffed {
        Some(_) => crate::thumbnails::analyze(data.clone()).await,
        None => None,
    };
    let id = db_id(state.ids.next());
    let size = data.len() as i64;
    let store_failed = |e: crate::storage::StorageError| {
        tracing::error!(error = %e, "storing attachment failed");
        ApiError::internal()
    };
    state
        .storage
        .put(&key(id), data, "application/octet-stream")
        .await
        .map_err(store_failed)?;
    let mut has_thumbnail = false;
    if let Some(thumb) = info.as_ref().and_then(|i| i.thumbnail.clone()) {
        if let Err(e) = state
            .storage
            .put(&thumbnail_key(id), thumb.into(), "application/octet-stream")
            .await
        {
            // Nothing refers to the original yet; don't leave it behind.
            if let Err(err) = state.storage.delete(&key(id)).await {
                tracing::warn!(error = %err, "removing unrecorded upload failed");
            }
            return Err(store_failed(e));
        }
        has_thumbnail = true;
    }
    let dimension = |v: u32| i32::try_from(v).ok();

    // The quota check and the insert that uses the space up are atomic, so
    // concurrent uploads can't each claim the same free space.
    let stored = async {
        let mut tx = state.db.begin().await?;
        lock_quota(&mut tx, &state, me).await?;
        check_quota(&mut tx, &state, me, size as u64).await?;
        let row: AttachmentRow = sqlx::query_as(AssertSqlSafe(format!(
            "INSERT INTO attachments (id, channel_id, uploader_id, filename, size, content_type,
                                      encrypted, expires_at, width, height, thumbnail)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING {COLUMNS}"
        )))
        .bind(id)
        .bind(db_id(channel_id))
        .bind(db_id(me))
        .bind(clean_filename(&query.filename))
        .bind(size)
        .bind(&content_type)
        .bind(query.encrypted)
        .bind(expiry(query.expires_in, state.config.uploads.max_age))
        .bind(info.as_ref().and_then(|i| dimension(i.width)))
        .bind(info.as_ref().and_then(|i| dimension(i.height)))
        .bind(has_thumbnail)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        ApiResult::Ok(row)
    }
    .await;
    match stored {
        Ok(row) => Ok((StatusCode::CREATED, Json(row.to_attachment()))),
        Err(e) => {
            // Nothing refers to the stored file; don't leave it behind.
            let mut keys = vec![key(id)];
            if has_thumbnail {
                keys.push(thumbnail_key(id));
            }
            for k in keys {
                if let Err(err) = state.storage.delete(&k).await {
                    tracing::warn!(error = %err, "removing unrecorded upload failed");
                }
            }
            Err(e)
        }
    }
}

fn too_large(max: u64) -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "file_too_large",
        format!("files may be at most {} MB", max / (1024 * 1024)),
    )
}

fn content_disposition(kind: &str, filename: &str) -> HeaderValue {
    let encoded: String = filename
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect();
    HeaderValue::from_str(&format!("{kind}; filename*=UTF-8''{encoded}"))
        .unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

/// An attachment `me` may download: whoever can read its message (or,
/// before it is sent, its uploader). Expired files are `410 Gone`.
async fn readable(state: &AppState, me: Snowflake, id: Snowflake) -> ApiResult<AttachmentRow> {
    let row: AttachmentRow = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM attachments WHERE id = $1"
    )))
    .bind(db_id(id))
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("attachment"))?;
    match (row.message_id, row.linked) {
        (None, false) if sf(row.uploader_id) == me => {}
        (Some(_), _) => {
            let (_, access) = channel_access(state, sf(row.channel_id), me)
                .await
                .map_err(|e| e.hide("attachment"))?;
            if let ChannelAccess::Guild { .. } = access {
                access
                    .require(Permissions::READ_HISTORY)
                    .map_err(|e| e.hide("attachment"))?;
            }
        }
        _ => return Err(ApiError::not_found("attachment")),
    }
    if row.expired() {
        return Err(ApiError::new(
            StatusCode::GONE,
            "attachment_expired",
            "this file has expired",
        ));
    }
    Ok(row)
}

fn read_failed(e: crate::storage::StorageError) -> ApiError {
    match e {
        crate::storage::StorageError::NotFound => ApiError::new(
            StatusCode::GONE,
            "attachment_expired",
            "this file is no longer available",
        ),
        other => {
            tracing::error!(error = %other, "reading attachment failed");
            ApiError::internal()
        }
    }
}

/// `GET /attachments/{id}` (supports `Range`)
pub async fn download(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(id): Path<Snowflake>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let row = readable(&state, me, id).await?;
    serve(&state, &row, &headers).await
}

/// `POST /attachments/{id}/stream`: a short-lived URL for media players.
pub async fn media_url(
    State(state): State<Arc<AppState>>,
    session: AuthSession,
    Path(id): Path<Snowflake>,
) -> ApiResult<Json<MediaUrl>> {
    let row = readable(&state, session.user, id).await?;
    let token = state
        .tokens
        .issue_media(session.user, session.session, sf(row.id))
        .map_err(|e| {
            tracing::error!(error = %e, "issuing media token failed");
            ApiError::internal()
        })?;
    Ok(Json(MediaUrl {
        path: format!("/attachments/{}/stream?token={token}", row.id),
        expires_at: OffsetDateTime::now_utc() + MEDIA_TOKEN_TTL,
    }))
}

/// `GET /attachments/{id}/stream?token=`: like the download, authorized by a
/// media token instead of a header, so `<video src>` can use it.
pub async fn stream(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Snowflake>,
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let claims = state
        .tokens
        .verify_media(&query.token, id)
        .filter(|c| state.guard.is_allowed(c.user_id, c.session_id))
        .ok_or_else(ApiError::unauthorized)?;
    // Access is checked again on every request (players make many).
    let row = readable(&state, claims.user_id, id).await?;
    let mut response = serve(&state, &row, &headers).await?;
    // Loaded by media elements of the client's (other) origin.
    response.headers_mut().insert(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("cross-origin"),
    );
    Ok(response)
}

/// How a file is served: images (detected from their bytes) and declared
/// audio/video inline with their type, everything else as opaque download.
fn served_type(row: &AttachmentRow) -> (HeaderValue, &'static str) {
    let t = &row.content_type;
    let inline = !row.encrypted
        && (t.starts_with("image/") || t.starts_with("audio/") || t.starts_with("video/"));
    match HeaderValue::from_str(t) {
        Ok(v) if inline => (v, "inline"),
        _ => (
            HeaderValue::from_static("application/octet-stream"),
            "attachment",
        ),
    }
}

/// A requested range lies outside the file (`416`).
#[derive(Debug, PartialEq, Eq)]
pub struct Unsatisfiable;

/// A single byte range of `bytes=` form within `size`, as (start, len).
/// `Ok(None)` = serve everything (no or unsupported header).
pub fn parse_range(header: Option<&str>, size: u64) -> Result<Option<(u64, u64)>, Unsatisfiable> {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return Ok(None);
    };
    if spec.contains(',') {
        // Multiple ranges: answering with the whole file is allowed.
        return Ok(None);
    }
    let Some((a, b)) = spec.trim().split_once('-') else {
        return Ok(None);
    };
    let (a, b) = (a.trim(), b.trim());
    let range = match (a.parse::<u64>().ok(), b.parse::<u64>().ok()) {
        (Some(start), end) if !a.is_empty() => {
            if start >= size || end.is_some_and(|e| e < start) || (!b.is_empty() && end.is_none()) {
                return Err(Unsatisfiable);
            }
            let end = end.unwrap_or(u64::MAX).min(size - 1);
            (start, end - start + 1)
        }
        (None, Some(suffix)) if a.is_empty() => {
            if suffix == 0 || size == 0 {
                return Err(Unsatisfiable);
            }
            let len = suffix.min(size);
            (size - len, len)
        }
        _ => return Ok(None),
    };
    Ok(Some(range))
}

async fn serve(state: &AppState, row: &AttachmentRow, headers: &HeaderMap) -> ApiResult<Response> {
    let size = row.size.max(0) as u64;
    let range = match parse_range(
        headers.get(header::RANGE).and_then(|v| v.to_str().ok()),
        size,
    ) {
        Ok(r) => r,
        Err(Unsatisfiable) => {
            let mut response = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            if let Ok(v) = HeaderValue::from_str(&format!("bytes */{size}")) {
                response.headers_mut().insert(header::CONTENT_RANGE, v);
            }
            return Ok(response);
        }
    };
    let stream = state
        .storage
        .get_range(&key(row.id), range)
        .await
        .map_err(read_failed)?;
    let mut response = Body::from_stream(stream).into_response();
    let (content_type, disposition) = served_type(row);
    let h = response.headers_mut();
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    match range {
        Some((start, len)) => {
            h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
            if let Ok(v) =
                HeaderValue::from_str(&format!("bytes {start}-{}/{size}", start + len - 1))
            {
                h.insert(header::CONTENT_RANGE, v);
            }
        }
        None => {
            h.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
        }
    }
    file_headers(
        h,
        content_type,
        content_disposition(disposition, &row.filename),
    );
    if range.is_some() {
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
    }
    Ok(response)
}

/// `GET /attachments/{id}/thumbnail`: a small JPEG/PNG preview of an image.
pub async fn thumbnail(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(id): Path<Snowflake>,
) -> ApiResult<Response> {
    let row = readable(&state, me, id).await?;
    if !row.thumbnail {
        return Err(ApiError::not_found("thumbnail"));
    }
    let bytes = state
        .storage
        .get_bytes(&thumbnail_key(row.id), 4 * 1024 * 1024)
        .await
        .map_err(read_failed)?;
    let kind = crate::previews::sniff_image(&bytes).ok_or_else(ApiError::internal)?;
    let mut response = Body::from(bytes).into_response();
    file_headers(
        response.headers_mut(),
        HeaderValue::from_static(kind),
        content_disposition("inline", &row.filename),
    );
    Ok(response)
}

fn file_headers(h: &mut HeaderMap, content_type: HeaderValue, disposition: HeaderValue) {
    h.insert(header::CONTENT_TYPE, content_type);
    h.insert(header::CONTENT_DISPOSITION, disposition);
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
}

#[derive(sqlx::FromRow)]
struct OwnRow {
    #[sqlx(flatten)]
    row: AttachmentRow,
    guild_id: Option<i64>,
    created_at: OffsetDateTime,
}

/// `GET /users/@me/attachments?before=`: the caller's files that still
/// take up storage here, newest first.
pub async fn own(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(query): Query<OwnAttachmentQuery>,
) -> ApiResult<Json<Vec<OwnAttachment>>> {
    let columns = COLUMNS
        .split(", ")
        .map(|c| format!("a.{}", c.trim()))
        .collect::<Vec<_>>()
        .join(", ");
    let rows: Vec<OwnRow> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {columns}, c.guild_id, a.created_at
         FROM attachments a LEFT JOIN channels c ON c.id = a.channel_id
         WHERE a.uploader_id = $1 AND NOT a.deleted AND a.id < $2
         ORDER BY a.id DESC LIMIT 50"
    )))
    .bind(db_id(me))
    .bind(query.before.map(db_id).unwrap_or(i64::MAX))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| OwnAttachment {
                attachment: r.row.to_attachment(),
                channel_id: sf(r.row.channel_id),
                guild_id: r.guild_id.map(sf),
                message_id: r.row.message_id.map(sf),
                created_at: r.created_at,
            })
            .collect(),
    ))
}

/// `DELETE /attachments/{id}`: the uploader removes a file. A sent file
/// stays listed in its message as gone, like an expired one.
pub async fn delete(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(id): Path<Snowflake>,
) -> ApiResult<StatusCode> {
    // Marked first, so a concurrent send can't link the file while its
    // blobs go (`link` skips deleted rows).
    let row: AttachmentRow = sqlx::query_as(AssertSqlSafe(format!(
        "UPDATE attachments SET deleted = true
         WHERE id = $1 AND uploader_id = $2 AND NOT deleted
         RETURNING {COLUMNS}"
    )))
    .bind(db_id(id))
    .bind(db_id(me))
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("attachment"))?;
    match remove_blobs(&state, &row).await {
        Ok(()) => purged(&state, row.id, row.message_id.is_some()).await?,
        // The row stays deleted but not purged: the cleanup task retries.
        Err(e) => {
            tracing::warn!(error = %e, attachment = row.id, "deleting attachment blob failed")
        }
    }
    if let Some(message_id) = row.message_id {
        publish_delete(&state, row.id, row.channel_id, message_id).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Records that a deleted attachment's blobs are gone: the row of a sent
/// one stays (its message lists the file as gone), others are removed.
async fn purged(state: &AppState, id: i64, sent: bool) -> Result<(), sqlx::Error> {
    let query = if sent {
        "UPDATE attachments SET purged = true WHERE id = $1"
    } else {
        "DELETE FROM attachments WHERE id = $1"
    };
    sqlx::query(query).bind(id).execute(&state.db).await?;
    Ok(())
}

async fn remove_blobs(
    state: &AppState,
    row: &AttachmentRow,
) -> Result<(), crate::storage::StorageError> {
    state.storage.delete(&key(row.id)).await?;
    if row.thumbnail {
        state.storage.delete(&thumbnail_key(row.id)).await?;
    }
    Ok(())
}

/// Tells everyone who can see the channel that a sent file is gone.
async fn publish_delete(
    state: &AppState,
    id: i64,
    channel_id: i64,
    message_id: i64,
) -> ApiResult<()> {
    let Some(guild_id): Option<Option<i64>> =
        sqlx::query_scalar("SELECT guild_id FROM channels WHERE id = $1")
            .bind(channel_id)
            .fetch_optional(&state.db)
            .await?
    else {
        return Ok(());
    };
    let event = ServerEvent::AttachmentDelete {
        id: sf(id),
        channel_id: sf(channel_id),
        message_id: sf(message_id),
    };
    match guild_id {
        Some(g) => state.bus.publish(Topic::Guild(sf(g)), event),
        None => {
            let users: Vec<i64> =
                sqlx::query_scalar("SELECT user_id FROM dm_participants WHERE channel_id = $1")
                    .bind(channel_id)
                    .fetch_all(&state.db)
                    .await?;
            for u in users {
                state.bus.publish(Topic::User(sf(u)), event.clone());
            }
        }
    }
    Ok(())
}

/// Deletes expired blobs and blobs of unsent or deleted attachments.
/// Returns how many were removed.
pub async fn cleanup_once(state: &AppState) -> anyhow::Result<usize> {
    let ids: Vec<i64> = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT id FROM attachments WHERE ({CLEANUP_DUE}) OR (deleted AND NOT purged) LIMIT $2"
    )))
    .bind(UNSENT_TTL_SECS as f64)
    .bind(CLEANUP_BATCH)
    .fetch_all(&state.db)
    .await?;
    let mut removed = 0;
    for id in ids {
        // Claims the row first, checking again under its lock: a send may
        // have linked the upload since the selection, and a claimed row
        // can't be linked any more (`link` skips deleted rows). Rows
        // claimed before whose blobs are still there (a failed deletion,
        // a crash) are claimed again.
        let claimed: Option<(Option<i64>, bool)> = sqlx::query_as(AssertSqlSafe(format!(
            "UPDATE attachments SET deleted = true
             WHERE id = $2 AND (({CLEANUP_DUE}) OR (deleted AND NOT purged))
             RETURNING message_id, thumbnail"
        )))
        .bind(UNSENT_TTL_SECS as f64)
        .bind(id)
        .fetch_optional(&state.db)
        .await?;
        let Some((message_id, thumbnail)) = claimed else {
            continue;
        };
        // A failed deletion leaves the row deleted but not purged, so the
        // next run retries (deleting is idempotent) and it can't be sent
        // meanwhile.
        let mut failed = false;
        if let Err(e) = state.storage.delete(&key(id)).await {
            tracing::warn!(error = %e, attachment = id, "deleting attachment blob failed");
            failed = true;
        } else if thumbnail {
            if let Err(e) = state.storage.delete(&thumbnail_key(id)).await {
                tracing::warn!(error = %e, attachment = id, "deleting thumbnail failed");
                failed = true;
            }
        }
        if failed {
            continue;
        }
        purged(state, id, message_id.is_some()).await?;
        removed += 1;
    }
    // Rows kept for a message that has been deleted since.
    sqlx::query("DELETE FROM attachments WHERE deleted AND purged AND message_id IS NULL")
        .execute(&state.db)
        .await?;
    super::unused_files::delete_queued(state).await?;
    Ok(removed)
}

/// Attachments whose blobs [`cleanup_once`] removes: expired ones, unsent
/// uploads older than `$1` seconds and those of deleted messages.
const CLEANUP_DUE: &str = "NOT deleted
    AND ((expires_at IS NOT NULL AND expires_at <= now())
         OR (message_id IS NULL
             AND (linked OR created_at < now() - make_interval(secs => $1))))";

pub fn spawn_background(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(CLEANUP_INTERVAL);
        loop {
            tick.tick().await;
            match cleanup_once(&state).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(removed = n, "removed expired attachments"),
                Err(e) => tracing::warn!(error = %e, "attachment cleanup failed"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_slots_are_released() {
        let user = Snowflake(u64::MAX >> 1);
        let taken: Vec<_> = (0..PARALLEL_UPLOADS)
            .map(|_| UploadSlot::take(user).unwrap())
            .collect();
        assert!(UploadSlot::take(user).is_err());
        drop(taken);
        assert!(UploadSlot::take(user).is_ok());
        assert!(!RUNNING_UPLOADS.lock().unwrap().contains_key(&user));
    }

    #[test]
    fn cleans_filenames() {
        assert_eq!(clean_filename("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(clean_filename("invoice\u{202E}fdp.exe"), "invoicefdp.exe");
        assert_eq!(clean_filename("a\u{0}b\nc.txt"), "abc.txt");
        assert_eq!(clean_filename("  ..hidden "), "hidden");
        assert_eq!(clean_filename(""), "file");
        assert_eq!(
            clean_filename(&"x".repeat(500)).chars().count(),
            limits::FILENAME_MAX
        );
    }

    #[test]
    fn cleans_content_types() {
        assert_eq!(
            clean_content_type(Some("application/pdf")),
            "application/pdf"
        );
        assert_eq!(
            clean_content_type(Some("Text/Plain; charset=utf-8")),
            "text/plain"
        );
        assert_eq!(
            clean_content_type(Some("image/svg+xml")),
            "application/octet-stream"
        );
        assert_eq!(
            clean_content_type(Some("text/html\r\nX: y")),
            "application/octet-stream"
        );
        assert_eq!(clean_content_type(None), "application/octet-stream");
    }

    #[test]
    fn parses_ranges() {
        assert_eq!(parse_range(None, 10), Ok(None));
        assert_eq!(parse_range(Some("bytes=0-3"), 10), Ok(Some((0, 4))));
        assert_eq!(parse_range(Some("bytes=5-"), 10), Ok(Some((5, 5))));
        assert_eq!(parse_range(Some("bytes=5-99"), 10), Ok(Some((5, 5))));
        assert_eq!(parse_range(Some("bytes=-3"), 10), Ok(Some((7, 3))));
        assert_eq!(parse_range(Some("bytes=-30"), 10), Ok(Some((0, 10))));
        assert_eq!(parse_range(Some("bytes=0-1,4-5"), 10), Ok(None));
        assert_eq!(parse_range(Some("items=0-1"), 10), Ok(None));
        assert_eq!(parse_range(Some("bytes=10-"), 10), Err(Unsatisfiable));
        assert_eq!(parse_range(Some("bytes=4-2"), 10), Err(Unsatisfiable));
        assert_eq!(parse_range(Some("bytes=-0"), 10), Err(Unsatisfiable));
        assert_eq!(parse_range(Some("bytes=1-x"), 10), Err(Unsatisfiable));
    }

    #[test]
    fn caps_expiry() {
        assert!(expiry(None, None).is_none());
        let day = Duration::from_secs(86_400);
        let capped = expiry(Some(7 * 86_400), Some(day)).unwrap();
        assert!(capped <= OffsetDateTime::now_utc() + day);
        let short = expiry(Some(1), None).unwrap();
        assert!(short >= OffsetDateTime::now_utc() + Duration::from_secs(MIN_EXPIRY_SECS - 1));
    }
}
