//! Avatars.
//!
//! Users upload their avatar to their home server (PNG, JPEG, GIF or WebP,
//! detected from the bytes). Avatars are public profile data, served under
//! `GET /avatars/{username}/{hash}` with a long cache lifetime (a new image
//! gets a new hash). Home servers announce the hash in federation tokens, so
//! other servers show it for remote users.
//!
//! Clients load every avatar from their *own* home server: avatars of
//! users of other servers through `GET /avatar-proxy?handle=&hash=`, which
//! fetches and caches them, so other servers never see who looks at them.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rookla_proto::api::{limits, User};
use rookla_proto::{Snowflake, UserId};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::account::require_local;
use super::attachments::UploadSlot;
use super::{image_cache, load_user};
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::state::{db_id, AppState};
use crate::storage::StorageError;

const HASH_LEN: usize = 16;

pub fn valid_hash(hash: &str) -> bool {
    hash.len() == HASH_LEN
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn key(user_id: i64, hash: &str) -> String {
    format!("avatars/{user_id}/{hash}")
}

/// The hash that names an image's content.
fn hash_of(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest
        .iter()
        .take(HASH_LEN / 2)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Whether both sides (as stated in the image's header) are at most `max`
/// pixels: a small file can still take a lot of memory to show.
fn fits(data: &[u8], max: u32) -> bool {
    crate::thumbnails::dimensions(data)
        .is_some_and(|(w, h)| (1..=max).contains(&w) && (1..=max).contains(&h))
}

/// Whether an image from another server is the one asked for, and one that
/// server should have accepted.
pub(super) fn genuine(data: &[u8], hash: &str, side: u32) -> bool {
    crate::previews::sniff_image(data).is_some() && hash_of(data) == hash && fits(data, side)
}

fn no_avatar() -> ApiError {
    ApiError::not_found("avatar")
}

/// The answer when an image can't be read: `missing`, unless the storage
/// failed (then clients may try again).
pub(crate) fn unreadable(e: StorageError, missing: ApiError) -> ApiError {
    match e {
        StorageError::NotFound => missing,
        other => {
            tracing::error!(error = %other, "reading an image failed");
            ApiError::internal()
        }
    }
}

/// Reads an uploaded avatar-sized image (PNG, JPEG, GIF or WebP, at most
/// `max` bytes and `side` pixels wide and high), strips its metadata and returns it with its hash.
pub(crate) async fn prepare_image(
    body: Body,
    what: &str,
    max: usize,
    side: u32,
) -> ApiResult<(axum::body::Bytes, String)> {
    let data = axum::body::to_bytes(body, max).await.map_err(|_| {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "file_too_large",
            format!("{what} may be at most {} KB", max / 1024),
        )
    })?;
    if crate::previews::sniff_image(&data).is_none() {
        return Err(ApiError::bad_request(
            "invalid_image",
            format!("{what} must be PNG, JPEG, GIF or WebP images"),
        ));
    }
    if !fits(&data, side) {
        return Err(ApiError::bad_request(
            "invalid_image",
            format!("{what} may be at most {side}x{side} pixels"),
        ));
    }
    let data = match crate::metadata::strip(&data) {
        Some(clean) => clean.into(),
        None => data,
    };
    let hash = hash_of(&data);
    Ok((data, hash))
}

/// `PUT /users/@me/avatar` (body: the image)
pub async fn upload(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    body: Body,
) -> ApiResult<Json<User>> {
    require_local(&state, me).await?;
    state.rate_limit(&format!("upload:{me}"), state.config.limits.uploads)?;
    let _slot = UploadSlot::take(me)?;
    let (data, hash) = prepare_image(
        body,
        "avatars",
        state.config.uploads.avatar_max_bytes as usize,
        limits::AVATAR_SIDE_MAX,
    )
    .await?;
    let mut tx = state.db.begin().await?;
    // One change at a time, the file included (see `drop_replaced`).
    let old: Option<String> =
        sqlx::query_scalar("SELECT avatar_hash FROM users WHERE id = $1 FOR UPDATE")
            .bind(db_id(me))
            .fetch_one(&mut *tx)
            .await?;
    state
        .storage
        .put(&key(db_id(me), &hash), data, "application/octet-stream")
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "storing avatar failed");
            ApiError::internal()
        })?;
    sqlx::query("UPDATE users SET avatar_hash = $2 WHERE id = $1")
        .bind(db_id(me))
        .bind(&hash)
        .execute(&mut *tx)
        .await?;
    let queued = crate::federation::queue_profile(&mut tx, &state, me).await?;
    tx.commit().await?;
    if let Some(old) = old {
        drop_replaced(&state, me, &old).await;
    }
    super::users::profile_changed(&state, me, queued).await?;
    Ok(Json(load_user(&state, me).await?))
}

/// Deletes an avatar's file unless it is (again) the current one. Failures
/// only leave an unused file behind.
async fn drop_replaced(state: &AppState, user: Snowflake, hash: &str) {
    let dropped = async {
        let mut tx = state.db.begin().await?;
        let current: Option<String> =
            sqlx::query_scalar("SELECT avatar_hash FROM users WHERE id = $1 FOR UPDATE")
                .bind(db_id(user))
                .fetch_one(&mut *tx)
                .await?;
        if current.as_deref() != Some(hash) {
            if let Err(e) = state.storage.delete(&key(db_id(user), hash)).await {
                tracing::warn!(error = %e, %user, "deleting an old avatar failed");
            }
        }
        tx.commit().await
    };
    if let Err(e) = dropped.await {
        tracing::warn!(error = %e, %user, "deleting an old avatar failed");
    }
}

/// `DELETE /users/@me/avatar`
pub async fn remove(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<User>> {
    require_local(&state, me).await?;
    let mut tx = state.db.begin().await?;
    let old: Option<String> =
        sqlx::query_scalar("SELECT avatar_hash FROM users WHERE id = $1 FOR UPDATE")
            .bind(db_id(me))
            .fetch_one(&mut *tx)
            .await?;
    sqlx::query("UPDATE users SET avatar_hash = NULL WHERE id = $1")
        .bind(db_id(me))
        .execute(&mut *tx)
        .await?;
    let queued = crate::federation::queue_profile(&mut tx, &state, me).await?;
    tx.commit().await?;
    if let Some(old) = old {
        drop_replaced(&state, me, &old).await;
    }
    super::users::profile_changed(&state, me, queued).await?;
    Ok(Json(load_user(&state, me).await?))
}

fn image_response(bytes: Vec<u8>) -> ApiResult<Response> {
    cached_image(bytes, "public, max-age=31536000, immutable").ok_or_else(no_avatar)
}

/// An image response for content-addressed images (a new image gets a new
/// URL), or `None` if the bytes aren't an image.
pub(crate) fn cached_image(bytes: Vec<u8>, cache_control: &'static str) -> Option<Response> {
    let kind = crate::previews::sniff_image(&bytes)?;
    let mut response = Body::from(bytes).into_response();
    let h = response.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    // Other servers' proxies and browsers on any origin may load it.
    h.insert(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("cross-origin"),
    );
    Some(response)
}

async fn local_avatar(state: &AppState, username: &str, hash: &str) -> ApiResult<Vec<u8>> {
    if !valid_hash(hash) {
        return Err(no_avatar());
    }
    let id: i64 = sqlx::query_scalar(
        "SELECT id FROM users WHERE lower(username) = lower($1) AND home_server IS NULL
           AND avatar_hash = $2",
    )
    .bind(username)
    .bind(hash)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(no_avatar)?;
    state
        .storage
        .get_bytes(
            &key(id, hash),
            state.config.uploads.avatar_max_bytes as usize,
        )
        .await
        .map_err(|e| unreadable(e, no_avatar()))
}

/// `GET /avatars/{username}/{hash}` (public): an avatar of a local user.
pub async fn get(
    State(state): State<Arc<AppState>>,
    Path((username, hash)): Path<(String, String)>,
) -> ApiResult<Response> {
    image_response(local_avatar(&state, &username, &hash).await?)
}

#[derive(Deserialize)]
pub struct ProxyQuery {
    pub handle: String,
    pub hash: String,
}

/// `GET /avatar-proxy?handle=&hash=`: any user's avatar, for local users;
/// avatars of other servers are fetched and cached here.
pub async fn proxy(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(query): Query<ProxyQuery>,
) -> ApiResult<Response> {
    require_local(&state, me).await?;
    let handle: UserId = query.handle.parse().map_err(|_| no_avatar())?;
    if !valid_hash(&query.hash) {
        return Err(no_avatar());
    }
    let server = handle.server_name();
    if server == state.config.server_name {
        return image_response(local_avatar(&state, handle.localpart(), &query.hash).await?);
    }
    let max = state.config.uploads.avatar_max_bytes as usize;
    let cached = image_cache::key(&handle.to_string(), &query.hash);
    if let Some(bytes) = image_cache::get(&state, &cached, max).await {
        return image_response(bytes);
    }
    state.rate_limit(&format!("avatarproxy:{me}"), state.config.limits.previews)?;
    state.config.federation.check(server)?;
    let doc = state
        .federation
        .discovery
        .get(&state.config.federation, server)
        .await?;
    let url = format!(
        "{}/avatars/{}/{}",
        doc.api_base_url.trim_end_matches('/'),
        handle.localpart(),
        query.hash
    );
    let (status, bytes) = crate::federation::http::send_limited(
        state.config.federation.insecure_http,
        reqwest::Method::GET,
        &url,
        HeaderMap::new(),
        None,
        max,
    )
    .await
    .map_err(|_| no_avatar())?;
    if !status.is_success() || !genuine(&bytes, &query.hash, limits::AVATAR_SIDE_MAX) {
        return Err(no_avatar());
    }
    image_cache::put(&state, &cached, bytes.clone()).await;
    image_response(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_and_keys() {
        assert!(valid_hash("0123456789abcdef"));
        assert!(!valid_hash("0123456789ABCDEF"));
        assert!(!valid_hash("../../etc/passwd"));
        assert!(!valid_hash("abc"));
    }
}
