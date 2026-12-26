//! End-to-end encryption (milestone M5).
//!
//! The server never sees plaintext of encrypted channels. It plays three
//! roles:
//! - **Authentication service** for its own users: it certifies each
//!   device's MLS signature key ([`DeviceCertificate`]) and stores the
//!   device's key packages.
//! - **Delivery service** for the channels it hosts: it totally orders
//!   commits per group (a commit is accepted only for the current epoch),
//!   stores ciphertext and group info and delivers welcomes.
//! - **Backup store** for its users' encrypted message history.
//!
//! Key packages of users on other servers are fetched from their home
//! server with signed S2S requests.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, OriginalUri, Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::Signer;
use futures_util::{stream, StreamExt};
use rookla_e2ee::{inspect, verify};
use rookla_proto::api::Channel;
use rookla_proto::e2ee::{
    group_id, limits, BackupEntry, BackupInfo, BackupQuery, ClaimedKeyPackage, CommitRequest,
    CommitResponse, CreateBackupRequest, DeleteBackupEntriesRequest, Device, DeviceCertificate,
    DeviceCertificatePayload, DeviceRef, EncryptedContent, EncryptedKind, GroupState,
    KeysClaimResponse, KeysQueryResponse, KeysRequest, PendingWelcome, PublicDevice,
    RegisterDeviceRequest, Tombstone, TombstoneQuery, UploadBackupRequest,
    UploadKeyPackagesRequest, WelcomeQuery,
};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::{Snowflake, UserId};
use serde::de::DeserializeOwned;
use sqlx::AssertSqlSafe;
use time::OffsetDateTime;

use super::{channel_access, load_channel, ChannelAccess, ChannelRow, KIND_DM, KIND_TEXT};
use crate::auth::AuthUser;
use crate::error::{validate_text, ApiError, ApiResult};
use crate::events::Topic;
use crate::federation::{http, s2s};
use crate::ratelimit::Rule;
use crate::state::{db_id, sf, AppState, UserRow};

/// `messages.mls_kind` values.
pub const MLS_APPLICATION: i16 = 1;
pub const MLS_COMMIT: i16 = 2;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/users/@me/devices",
            get(list_devices).post(register_device),
        )
        .route("/users/@me/devices/{device_id}", delete(delete_device))
        .route(
            "/users/@me/devices/{device_id}/key-packages",
            post(upload_key_packages)
                .layer(DefaultBodyLimit::max(limits::KEY_PACKAGE_UPLOAD_BYTES_MAX)),
        )
        .route("/users/@me/mls/welcomes", get(list_welcomes))
        .route(
            "/users/@me/mls/welcomes/{welcome_id}",
            delete(delete_welcome),
        )
        .route(
            "/users/@me/backup",
            get(get_backup).put(create_backup).delete(delete_backup),
        )
        .route(
            "/users/@me/backup/entries",
            get(backup_entries)
                .put(upload_backup_entries)
                .delete(delete_backup_entries)
                .layer(DefaultBodyLimit::max(limits::BACKUP_UPLOAD_BYTES_MAX)),
        )
        .route("/channels/{channel_id}/encryption", post(enable_encryption))
        .route("/channels/{channel_id}/mls", get(group_state))
        .route("/channels/{channel_id}/mls/members", get(channel_members))
        .route("/channels/{channel_id}/mls/devices", post(channel_devices))
        .route("/channels/{channel_id}/mls/claim", post(channel_claim))
        .route(
            "/channels/{channel_id}/mls/commit",
            post(commit).layer(DefaultBodyLimit::max(limits::COMMIT_REQUEST_BYTES_MAX)),
        )
        .route(
            "/channels/{channel_id}/mls/commits",
            get(super::messages::commits),
        )
        .route("/channels/{channel_id}/mls/deleted", get(tombstones))
        .route("/s2s/keys/query", post(s2s_query))
        .route("/s2s/keys/claim", post(s2s_claim))
}

fn bad(code: &'static str, message: &str) -> ApiError {
    ApiError::bad_request(code, message.to_owned())
}

fn check_size(data: &str, max: usize, field: &'static str) -> ApiResult<()> {
    if data.is_empty() || data.len() > max {
        return Err(ApiError::bad_request(
            "invalid_field",
            format!("{field} is empty or too large"),
        ));
    }
    Ok(())
}

async fn local_user(state: &AppState, me: Snowflake) -> ApiResult<UserRow> {
    let row: UserRow =
        sqlx::query_as("SELECT id, username, home_server, display_name FROM users WHERE id = $1")
            .bind(db_id(me))
            .fetch_one(&state.db)
            .await?;
    if row.home_server.is_some() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "remote_user",
            "devices and backups are managed by your home server",
        ));
    }
    Ok(row)
}

// ---------------------------------------------------------------- devices

#[derive(sqlx::FromRow)]
struct DeviceRow {
    id: i64,
    name: String,
    signature_key: String,
    certificate: String,
    created_at: OffsetDateTime,
    key_packages: i64,
    last_resort_at: Option<OffsetDateTime>,
}

/// SQL condition: the key package `k` is young enough to hand out
/// ([`limits::KEY_PACKAGE_MAX_AGE_DAYS`]).
const FRESH: &str = "k.created_at > now() - make_interval(days => 60)";
const _: () = assert!(limits::KEY_PACKAGE_MAX_AGE_DAYS == 60, "update FRESH");

/// How long a welcome waits for its device. A device that stays away longer
/// joins with an external commit instead.
const WELCOME_RETENTION_DAYS: i32 = 180;

/// SQL condition: every device fetched the welcome `w` (or lost it).
const UNUSED_WELCOME: &str = "NOT EXISTS (SELECT 1 FROM mls_welcomes p
     WHERE p.commit_message_id = w.commit_message_id)";

/// Deletes expired one-time key packages (expired last-resort packages stay
/// until the device replaces them, but are no longer handed out), old
/// tombstones, also those of deleted channels, and welcomes that no device
/// will fetch: those of deleted local devices and old ones.
pub async fn purge_expired(state: &AppState) -> ApiResult<u64> {
    let packages = sqlx::query(AssertSqlSafe(format!(
        "DELETE FROM key_packages k WHERE NOT k.last_resort AND NOT ({FRESH})"
    )))
    .execute(&state.db)
    .await?;
    let tombstones = sqlx::query(
        "DELETE FROM message_tombstones t
         WHERE t.deleted_at < now() - make_interval(days => $1)
            OR NOT EXISTS (SELECT 1 FROM channels c WHERE c.id = t.channel_id)",
    )
    .bind(limits::TOMBSTONE_RETENTION_DAYS as i32)
    .execute(&state.db)
    .await?;
    let welcomes = sqlx::query(
        "DELETE FROM mls_welcomes w
         WHERE w.created_at < now() - make_interval(days => $1)
            OR (EXISTS (SELECT 1 FROM users u WHERE u.id = w.user_id AND u.home_server IS NULL)
                AND NOT EXISTS (SELECT 1 FROM devices d WHERE d.id = w.device_id))",
    )
    .bind(WELCOME_RETENTION_DAYS)
    .execute(&state.db)
    .await?;
    sqlx::query(AssertSqlSafe(format!(
        "DELETE FROM mls_welcome_data w WHERE {UNUSED_WELCOME}"
    )))
    .execute(&state.db)
    .await?;
    Ok(packages.rows_affected() + tombstones.rows_affected() + welcomes.rows_affected())
}

/// Runs [`purge_expired`] every few hours.
pub fn spawn_background(state: Arc<AppState>) {
    tokio::spawn(async move {
        match purge_unverifiable_key_packages(&state).await {
            Ok(0) => {}
            Ok(n) => tracing::info!(removed = n, "removed key packages signed by a revoked key"),
            Err(e) => tracing::warn!(error = %e.message, "key package check failed"),
        }
        let mut tick = tokio::time::interval(Duration::from_secs(6 * 60 * 60));
        loop {
            tick.tick().await;
            match purge_expired(&state).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(removed = n, "removed expired E2EE data"),
                Err(e) => tracing::warn!(error = %e.message, "E2EE cleanup failed"),
            }
        }
    });
}

/// Re-issues the certificates of local devices that were signed with an
/// older server key (after `rookla-server keys rotate`). Devices pick up the
/// new certificate on their next key package check. Returns the number of
/// devices re-certified.
pub async fn recertify_devices(state: &AppState) -> ApiResult<u64> {
    let rows: Vec<(i64, String, String)> =
        sqlx::query_as("SELECT id, signature_key, certificate FROM devices")
            .fetch_all(&state.db)
            .await?;
    let mut count = 0;
    for (id, signature_key, text) in rows {
        let old = parse_certificate(&text)?;
        if old.key_id == state.key.key_id() {
            continue;
        }
        let payload: DeviceCertificatePayload =
            serde_json::from_str(&old.payload).map_err(|_| ApiError::internal())?;
        let certificate = certify(state, &payload.user, payload.device_id, &signature_key);
        let cert_json = serde_json::to_string(&certificate).expect("certificate serializes");
        sqlx::query("UPDATE devices SET certificate = $2 WHERE id = $1")
            .bind(id)
            .bind(&cert_json)
            .execute(&state.db)
            .await?;
        count += 1;
    }
    Ok(count)
}

/// Deletes key packages whose certificate was signed by a key this server
/// no longer publishes (revoked): nobody could verify them. Returns the
/// number deleted.
pub async fn purge_unverifiable_key_packages(state: &AppState) -> ApiResult<u64> {
    let published: Vec<String> = state
        .key
        .published()
        .into_iter()
        .map(|k| k.key_id)
        .collect();
    let mut after = 0i64;
    let mut stale = Vec::new();
    loop {
        let rows: Vec<(i64, String)> =
            sqlx::query_as("SELECT id, data FROM key_packages WHERE id > $1 ORDER BY id LIMIT 500")
                .bind(after)
                .fetch_all(&state.db)
                .await?;
        let Some(last) = rows.last() else { break };
        after = last.0;
        for (id, data) in rows {
            let key_id = inspect::key_package(&data)
                .and_then(|info| rookla_e2ee::cert::from_identity(&info.identity).ok())
                .map(|cert| cert.key_id);
            if !key_id.is_some_and(|k| published.contains(&k)) {
                stale.push(id);
            }
        }
    }
    if stale.is_empty() {
        return Ok(0);
    }
    let done = sqlx::query("DELETE FROM key_packages WHERE id = ANY($1)")
        .bind(&stale)
        .execute(&state.db)
        .await?;
    Ok(done.rows_affected())
}

fn device_select() -> String {
    format!(
        "SELECT d.id, d.name, d.signature_key, d.certificate, d.created_at,
            (SELECT count(*) FROM key_packages k
             WHERE k.device_id = d.id AND NOT k.last_resort AND {FRESH}) AS key_packages,
            (SELECT k.created_at FROM key_packages k
             WHERE k.device_id = d.id AND k.last_resort AND {FRESH}) AS last_resort_at
         FROM devices d"
    )
}

fn parse_certificate(text: &str) -> ApiResult<DeviceCertificate> {
    serde_json::from_str(text).map_err(|_| ApiError::internal())
}

fn to_device(row: DeviceRow) -> ApiResult<Device> {
    Ok(Device {
        id: sf(row.id),
        name: row.name,
        certificate: parse_certificate(&row.certificate)?,
        created_at: row.created_at,
        key_packages: row.key_packages,
        last_resort_at: row.last_resort_at,
    })
}

async fn my_device(state: &AppState, me: Snowflake, device_id: Snowflake) -> ApiResult<DeviceRow> {
    sqlx::query_as(AssertSqlSafe(format!(
        "{} WHERE d.id = $1 AND d.user_id = $2",
        device_select()
    )))
    .bind(db_id(device_id))
    .bind(db_id(me))
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("device"))
}

async fn list_devices(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<Vec<Device>>> {
    local_user(&state, me).await?;
    let rows: Vec<DeviceRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{} WHERE d.user_id = $1 ORDER BY d.id",
        device_select()
    )))
    .bind(db_id(me))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter().map(to_device).collect::<ApiResult<_>>()?,
    ))
}

/// Signs a device certificate with this server's key.
fn certify(state: &AppState, user: &UserId, device_id: Snowflake, key: &str) -> DeviceCertificate {
    let payload = serde_json::to_string(&DeviceCertificatePayload {
        v: 1,
        user: user.clone(),
        device_id,
        signature_key: key.to_owned(),
        issued_at: OffsetDateTime::now_utc().unix_timestamp(),
    })
    .expect("payload serializes");
    let signature = state
        .key
        .signing_key()
        .sign(&rookla_e2ee::cert::signing_input(&payload));
    DeviceCertificate {
        payload,
        key_id: state.key.key_id().to_owned(),
        signature: URL_SAFE_NO_PAD.encode(signature.to_bytes()),
    }
}

async fn register_device(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<RegisterDeviceRequest>,
) -> ApiResult<(StatusCode, Json<Device>)> {
    state.rate_limit(&format!("keys:{me}"), state.config.limits.keys)?;
    let row = local_user(&state, me).await?;
    let name = validate_text(&req.name, limits::DEVICE_NAME_MAX, "name")?;
    let key_ok = URL_SAFE_NO_PAD
        .decode(&req.signature_key)
        .is_ok_and(|k| k.len() == 32);
    if !key_ok {
        return Err(bad(
            "invalid_key",
            "signature_key must be an Ed25519 public key",
        ));
    }
    // Registrations of one account take turns (row lock), so two of them
    // can't both pass the count with the last free slot.
    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE")
        .bind(db_id(me))
        .execute(&mut *tx)
        .await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM devices WHERE user_id = $1")
        .bind(db_id(me))
        .fetch_one(&mut *tx)
        .await?;
    if count as usize >= limits::DEVICES_MAX {
        return Err(bad(
            "too_many_devices",
            "remove a device before adding another",
        ));
    }
    let id = state.ids.next();
    let handle = state.user_from_row(row).handle;
    let certificate = certify(&state, &handle, id, &req.signature_key);
    let cert_json = serde_json::to_string(&certificate).expect("certificate serializes");
    let inserted = sqlx::query(
        "INSERT INTO devices (id, user_id, name, signature_key, certificate)
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT (signature_key) DO NOTHING",
    )
    .bind(db_id(id))
    .bind(db_id(me))
    .bind(&name)
    .bind(&req.signature_key)
    .bind(&cert_json)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    if inserted.rows_affected() == 0 {
        return Err(ApiError::conflict(
            "device_exists",
            "this key is already registered",
        ));
    }
    let row = my_device(&state, me, id).await?;
    // Other devices of the account check for devices they don't know.
    state
        .bus
        .publish(Topic::User(me), ServerEvent::DevicesUpdate);
    Ok((StatusCode::CREATED, Json(to_device(row)?)))
}

async fn delete_device(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(device_id): Path<Snowflake>,
) -> ApiResult<StatusCode> {
    let mut tx = state.db.begin().await?;
    let deleted = sqlx::query("DELETE FROM devices WHERE id = $1 AND user_id = $2")
        .bind(db_id(device_id))
        .bind(db_id(me))
        .execute(&mut *tx)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::not_found("device"));
    }
    // Its welcomes (here; those on other servers expire there).
    sqlx::query("DELETE FROM mls_welcomes WHERE user_id = $1 AND device_id = $2")
        .bind(db_id(me))
        .bind(db_id(device_id))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    state
        .bus
        .publish(Topic::User(me), ServerEvent::DevicesUpdate);
    Ok(StatusCode::NO_CONTENT)
}

async fn upload_key_packages(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(device_id): Path<Snowflake>,
    Json(req): Json<UploadKeyPackagesRequest>,
) -> ApiResult<Json<Device>> {
    state.rate_limit(&format!("keys:{me}"), state.config.limits.keys)?;
    let device = my_device(&state, me, device_id).await?;
    if req.key_packages.len() > limits::KEY_PACKAGES_PER_UPLOAD {
        return Err(bad("too_many_key_packages", "too many key packages"));
    }
    // Every package must carry exactly this device's certificate and key.
    let certificate = parse_certificate(&device.certificate)?;
    let identity = rookla_e2ee::cert::to_identity(&certificate);
    let signature_key = URL_SAFE_NO_PAD
        .decode(&device.signature_key)
        .map_err(|_| ApiError::internal())?;
    let check = |data: &str, last_resort: bool| -> ApiResult<()> {
        check_size(data, limits::KEY_PACKAGE_BYTES_MAX, "key_package")?;
        let info = inspect::key_package(data)
            .ok_or_else(|| bad("invalid_key_package", "invalid key package"))?;
        if info.identity != identity || info.signature_key != signature_key {
            return Err(bad(
                "invalid_key_package",
                "key package belongs to another device",
            ));
        }
        if info.last_resort != last_resort {
            return Err(bad(
                "invalid_key_package",
                "last-resort flag does not match",
            ));
        }
        Ok(())
    };
    for data in &req.key_packages {
        check(data, false)?;
    }
    if let Some(data) = &req.last_resort {
        check(data, true)?;
    }

    // Uploads of one device take turns (row lock), so two of them can't both
    // pass the count or replace the last-resort package at once.
    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT 1 FROM devices WHERE id = $1 FOR NO KEY UPDATE")
        .bind(db_id(device_id))
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError::not_found("device"))?;
    sqlx::query(AssertSqlSafe(format!(
        "DELETE FROM key_packages k WHERE k.device_id = $1 AND NOT k.last_resort AND NOT ({FRESH})"
    )))
    .bind(db_id(device_id))
    .execute(&mut *tx)
    .await?;
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM key_packages WHERE device_id = $1 AND NOT last_resort",
    )
    .bind(db_id(device_id))
    .fetch_one(&mut *tx)
    .await?;
    if stored as usize + req.key_packages.len() > limits::KEY_PACKAGES_MAX {
        return Err(bad(
            "too_many_key_packages",
            "the device has enough key packages",
        ));
    }
    for data in &req.key_packages {
        sqlx::query("INSERT INTO key_packages (device_id, data) VALUES ($1, $2)")
            .bind(db_id(device_id))
            .bind(data)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(data) = &req.last_resort {
        sqlx::query("DELETE FROM key_packages WHERE device_id = $1 AND last_resort")
            .bind(db_id(device_id))
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO key_packages (device_id, data, last_resort) VALUES ($1, $2, true)",
        )
        .bind(db_id(device_id))
        .bind(data)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(to_device(my_device(&state, me, device_id).await?)?))
}

// ------------------------------------------------------- key query / claim

/// Devices of local users, by handle.
async fn local_devices(state: &AppState, users: &[UserId]) -> ApiResult<Vec<PublicDevice>> {
    let names: Vec<&str> = users
        .iter()
        .filter(|u| u.server_name() == state.config.server_name)
        .map(|u| u.localpart())
        .collect();
    let certs: Vec<(String, String)> = sqlx::query_as(
        "SELECT u.username, d.certificate FROM devices d JOIN users u ON u.id = d.user_id
         WHERE u.username = ANY($1) AND u.home_server IS NULL ORDER BY u.id, d.id",
    )
    .bind(&names)
    .fetch_all(&state.db)
    .await?;
    let mut out = Vec::with_capacity(certs.len());
    for (name, cert) in certs {
        let user = users
            .iter()
            .find(|u| u.localpart() == name && u.server_name() == state.config.server_name)
            .ok_or_else(ApiError::internal)?;
        let certificate = parse_certificate(&cert)?;
        let payload: DeviceCertificatePayload =
            serde_json::from_str(&certificate.payload).map_err(|_| ApiError::internal())?;
        out.push(PublicDevice {
            user: user.clone(),
            device_id: payload.device_id,
            certificate,
        });
    }
    Ok(out)
}

/// Claims one key package for every device of the given local users: a
/// one-time package if one is left, else the last-resort package.
async fn local_claim(
    state: &AppState,
    users: &[UserId],
    exclude: Option<&DeviceRef>,
) -> ApiResult<Vec<ClaimedKeyPackage>> {
    let mut out = Vec::new();
    for device in local_devices(state, users).await? {
        if exclude.is_some_and(|e| e.user == device.user && e.device_id == device.device_id) {
            continue;
        }
        let one_time: Option<String> = sqlx::query_scalar(AssertSqlSafe(format!(
            "DELETE FROM key_packages WHERE id = (
                 SELECT k.id FROM key_packages k
                 WHERE k.device_id = $1 AND NOT k.last_resort AND {FRESH}
                 ORDER BY k.id LIMIT 1 FOR UPDATE SKIP LOCKED)
             RETURNING data"
        )))
        .bind(db_id(device.device_id))
        .fetch_optional(&state.db)
        .await?;
        let package = match one_time {
            Some(data) => Some(data),
            None => {
                sqlx::query_scalar(AssertSqlSafe(format!(
                    "SELECT k.data FROM key_packages k
                     WHERE k.device_id = $1 AND k.last_resort AND {FRESH}"
                )))
                .bind(db_id(device.device_id))
                .fetch_optional(&state.db)
                .await?
            }
        };
        if let Some(key_package) = package {
            out.push(ClaimedKeyPackage {
                user: device.user,
                device_id: device.device_id,
                certificate: device.certificate,
                key_package,
            });
        }
    }
    Ok(out)
}

/// Groups users by home server.
fn by_server(users: &[UserId]) -> BTreeMap<String, Vec<UserId>> {
    let mut map: BTreeMap<String, Vec<UserId>> = BTreeMap::new();
    for user in users {
        map.entry(user.server_name().to_owned())
            .or_default()
            .push(user.clone());
    }
    map
}

/// How long other servers get to answer a key request, all together. Well
/// below the request timeout, so the servers that did answer still count.
const HOME_SERVERS_TIMEOUT: Duration = Duration::from_secs(15);
/// Home servers asked at the same time.
const HOME_SERVERS_PARALLEL: usize = 32;

/// Asks the home servers of remote users with signed requests: servers in
/// parallel, the users of one server in batches of
/// [`limits::USERS_PER_QUERY`]. A server that fails or takes too long is
/// skipped (logged) from that batch on. Returns each answer with its server
/// and the users it is about.
async fn ask_home_servers<R: DeserializeOwned + Send>(
    state: &AppState,
    servers: BTreeMap<String, Vec<UserId>>,
    path: &'static str,
    exclude: Option<&DeviceRef>,
    max_response: usize,
) -> Vec<(String, Vec<UserId>, R)> {
    let deadline = tokio::time::Instant::now() + HOME_SERVERS_TIMEOUT;
    let mut requests = Vec::with_capacity(servers.len());
    for (server, users) in servers {
        requests.push(async move {
            let mut answers = Vec::new();
            for batch in users.chunks(limits::USERS_PER_QUERY) {
                let req = KeysRequest {
                    users: batch.to_vec(),
                    exclude_device: exclude.filter(|e| e.user.server_name() == server).cloned(),
                };
                let answer = tokio::time::timeout_at(
                    deadline,
                    s2s::post_limited::<_, R>(state, &server, path, &req, max_response),
                )
                .await;
                match answer {
                    Ok(Ok(res)) => answers.push((server.clone(), req.users, res)),
                    Ok(Err(err)) => {
                        tracing::warn!(%server, %path, code = err.code, "key request failed");
                        break;
                    }
                    Err(_) => {
                        tracing::warn!(%server, %path, "key request took too long");
                        break;
                    }
                }
            }
            answers
        });
    }
    stream::iter(requests)
        .buffer_unordered(HOME_SERVERS_PARALLEL)
        .concat()
        .await
}

/// Devices of any users: local ones from the database, remote ones from
/// their home servers. Unreachable servers are skipped; their users are
/// missing from `answered`.
async fn query_devices(state: &AppState, users: &[UserId]) -> ApiResult<KeysQueryResponse> {
    let mut servers = by_server(users);
    let mut answered = servers
        .remove(&state.config.server_name)
        .unwrap_or_default();
    let mut devices = local_devices(state, &answered).await?;
    let answers = ask_home_servers::<KeysQueryResponse>(
        state,
        servers,
        "/s2s/keys/query",
        None,
        http::MAX_RESPONSE_BYTES,
    )
    .await;
    for (server, users, res) in answers {
        // Only accept devices of users of the answering server.
        devices.extend(
            res.devices
                .into_iter()
                .filter(|d| d.user.server_name() == server && users.contains(&d.user)),
        );
        answered.extend(users);
    }
    Ok(KeysQueryResponse { devices, answered })
}

async fn claim_keys(
    state: &AppState,
    users: &[UserId],
    exclude: Option<&DeviceRef>,
) -> ApiResult<Vec<ClaimedKeyPackage>> {
    let mut servers = by_server(users);
    let local = servers
        .remove(&state.config.server_name)
        .unwrap_or_default();
    let mut out = local_claim(state, &local, exclude).await?;
    let answers = ask_home_servers::<KeysClaimResponse>(
        state,
        servers,
        "/s2s/keys/claim",
        exclude,
        limits::KEY_CLAIM_RESPONSE_BYTES_MAX,
    )
    .await;
    for (server, users, res) in answers {
        out.extend(
            res.key_packages
                .into_iter()
                .filter(|k| k.user.server_name() == server && users.contains(&k.user)),
        );
    }
    Ok(out)
}

/// An encrypted channel and who may be in its MLS group: the participants
/// of a DM, or everyone who can view a guild channel (local id and handle).
struct EncryptedChannel {
    row: ChannelRow,
    /// Set for guild channels.
    guild_id: Option<Snowflake>,
    participants: Vec<Snowflake>,
    handles: Vec<UserId>,
    members: Vec<(Snowflake, UserId)>,
}

impl EncryptedChannel {
    fn local_id(&self, handle: &UserId) -> Option<Snowflake> {
        self.members
            .iter()
            .find(|(_, h)| h == handle)
            .map(|(id, _)| *id)
    }

    fn is_dm(&self) -> bool {
        self.guild_id.is_none()
    }

    fn max_devices(&self) -> usize {
        if self.is_dm() {
            2 * limits::DEVICES_MAX
        } else {
            limits::CHANNEL_DEVICES_MAX
        }
    }

    /// Delivers an event to everyone who can see the channel.
    fn publish(&self, state: &AppState, event: ServerEvent) {
        match self.guild_id {
            // The gateway filters guild events by channel visibility.
            Some(guild_id) => state.bus.publish(Topic::Guild(guild_id), event),
            None => {
                for user in &self.participants {
                    state.bus.publish(Topic::User(*user), event.clone());
                }
            }
        }
    }
}

/// Members of a guild who can view one of its channels.
pub async fn channel_viewers(
    state: &AppState,
    guild_id: Snowflake,
    channel_id: i64,
) -> ApiResult<Vec<Snowflake>> {
    // Two queries for all members instead of two per member.
    let members: Vec<(i64, Vec<i64>)> = sqlx::query_as(
        "SELECT m.user_id,
                COALESCE(array_agg(mr.role_id) FILTER (WHERE mr.role_id IS NOT NULL), '{}')
         FROM members m
         LEFT JOIN member_roles mr ON mr.guild_id = m.guild_id AND mr.user_id = m.user_id
         WHERE m.guild_id = $1
         GROUP BY m.user_id",
    )
    .bind(db_id(guild_id))
    .fetch_all(&state.db)
    .await?;
    let snapshot = super::perms::GuildSnapshot::load(&state.db, guild_id).await?;
    Ok(members
        .into_iter()
        .filter_map(|(user, roles)| {
            snapshot
                .can_view(channel_id, sf(user), roles)
                .then_some(sf(user))
        })
        .collect())
}

async fn participant_handles(
    state: &AppState,
    participants: &[Snowflake],
) -> ApiResult<Vec<(Snowflake, UserId)>> {
    let ids: Vec<i64> = participants.iter().map(|p| db_id(*p)).collect();
    let rows: Vec<UserRow> = sqlx::query_as(
        "SELECT id, username, home_server, display_name FROM users WHERE id = ANY($1) ORDER BY id",
    )
    .bind(&ids)
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| (sf(r.id), state.user_from_row(r).handle))
        .collect())
}

/// Loads an encrypted channel the user can see.
async fn encrypted_channel(
    state: &AppState,
    channel_id: Snowflake,
    me: Snowflake,
) -> ApiResult<EncryptedChannel> {
    let (row, access) = channel_access(state, channel_id, me).await?;
    if !row.encrypted {
        return Err(bad(
            "not_encrypted",
            "this channel is not end-to-end encrypted",
        ));
    }
    let (guild_id, participants) = match access {
        ChannelAccess::Dm { participants } => (None, participants),
        ChannelAccess::Guild { guild_id, .. } => (
            Some(guild_id),
            channel_viewers(state, guild_id, row.id).await?,
        ),
    };
    let members = participant_handles(state, &participants).await?;
    Ok(EncryptedChannel {
        row,
        guild_id,
        participants,
        handles: members.iter().map(|(_, h)| h.clone()).collect(),
        members,
    })
}

/// `GET /channels/{id}/mls/members`: users allowed in the channel's group.
/// For guild channels this follows the permissions, so clients learn whom
/// to add and whose devices to remove.
async fn channel_members(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
) -> ApiResult<Json<Vec<UserId>>> {
    let channel = encrypted_channel(&state, channel_id, me).await?;
    Ok(Json(channel.handles))
}

/// Restricts a request's users to the channel's participants (all if empty).
fn requested_users(dm: &EncryptedChannel, req: &KeysRequest) -> ApiResult<Vec<UserId>> {
    if req.users.is_empty() {
        return Ok(dm.handles.clone());
    }
    if req.users.len() > limits::USERS_PER_QUERY
        || req.users.iter().any(|u| !dm.handles.contains(u))
    {
        return Err(bad("invalid_users", "only participants can be queried"));
    }
    Ok(req.users.clone())
}

/// `POST /channels/{id}/mls/devices`: devices of the channel's participants.
async fn channel_devices(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
    Json(req): Json<KeysRequest>,
) -> ApiResult<Json<KeysQueryResponse>> {
    state.rate_limit(&format!("keys:{me}"), state.config.limits.keys)?;
    let dm = encrypted_channel(&state, channel_id, me).await?;
    let users = requested_users(&dm, &req)?;
    Ok(Json(query_devices(&state, &users).await?))
}

/// `POST /channels/{id}/mls/claim`: claims key packages of participants'
/// devices to add them to the channel's group.
async fn channel_claim(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
    Json(req): Json<KeysRequest>,
) -> ApiResult<Json<KeysClaimResponse>> {
    state.rate_limit(&format!("keys:{me}"), state.config.limits.keys)?;
    let dm = encrypted_channel(&state, channel_id, me).await?;
    let users = requested_users(&dm, &req)?;
    Ok(Json(KeysClaimResponse {
        key_packages: claim_keys(&state, &users, req.exclude_device.as_ref()).await?,
    }))
}

/// Verifies an S2S keys request; all users must be local.
async fn s2s_keys_request(
    state: &AppState,
    ip: std::net::IpAddr,
    method: &Method,
    uri: &axum::http::Uri,
    headers: &HeaderMap,
    body: &Bytes,
) -> ApiResult<KeysRequest> {
    // Own buckets: a large channel takes many of these requests, which must
    // not use up the limit for DMs and notifications.
    state.rate_limit(&format!("s2s-keys-ip:{ip}"), state.config.limits.keys)?;
    let origin = s2s::verify(state, method, uri.path(), headers, body).await?;
    state.rate_limit(&format!("s2s-keys:{origin}"), state.config.limits.keys)?;
    let req: KeysRequest =
        serde_json::from_slice(body).map_err(|_| bad("invalid_body", "invalid keys request"))?;
    if req.users.len() > limits::USERS_PER_QUERY
        || req
            .users
            .iter()
            .any(|u| u.server_name() != state.config.server_name)
    {
        return Err(bad(
            "invalid_users",
            "only users of this server can be queried",
        ));
    }
    Ok(req)
}

async fn s2s_query(
    State(state): State<Arc<AppState>>,
    crate::auth::ClientIp(ip): crate::auth::ClientIp,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<KeysQueryResponse>> {
    let req = s2s_keys_request(&state, ip, &method, &uri, &headers, &body).await?;
    Ok(Json(KeysQueryResponse {
        devices: local_devices(&state, &req.users).await?,
        answered: req.users,
    }))
}

async fn s2s_claim(
    State(state): State<Arc<AppState>>,
    crate::auth::ClientIp(ip): crate::auth::ClientIp,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<KeysClaimResponse>> {
    let req = s2s_keys_request(&state, ip, &method, &uri, &headers, &body).await?;
    Ok(Json(KeysClaimResponse {
        key_packages: local_claim(&state, &req.users, req.exclude_device.as_ref()).await?,
    }))
}

// -------------------------------------------------------- delivery service

fn group_id_b64(state: &AppState, channel_id: Snowflake, dm: bool) -> String {
    URL_SAFE_NO_PAD.encode(group_id(&state.config.server_name, channel_id, dm))
}

/// `POST /channels/{id}/encryption`: switches a DM or guild text channel to
/// end-to-end encryption. One-way: it can never be switched off again.
/// Guild channels need MANAGE_CHANNELS and at most
/// `CHANNEL_DEVICES_MAX` devices among the users who can see them.
async fn enable_encryption(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
) -> ApiResult<Json<Channel>> {
    state.rate_limit(&format!("keys:{me}"), state.config.limits.keys)?;
    let (row, access) = channel_access(&state, channel_id, me).await?;
    let guild_id = match &access {
        ChannelAccess::Dm { .. } if row.kind == KIND_DM => None,
        ChannelAccess::Guild { guild_id, access } if row.kind == KIND_TEXT => {
            access.require(rookla_proto::Permissions::MANAGE_CHANNELS)?;
            Some(*guild_id)
        }
        _ => {
            return Err(bad(
                "invalid_channel",
                "only direct messages and text channels can be encrypted",
            ))
        }
    };
    if let (Some(guild_id), false) = (guild_id, row.encrypted) {
        let viewers = channel_viewers(&state, guild_id, row.id).await?;
        let handles: Vec<UserId> = participant_handles(&state, &viewers)
            .await?
            .into_iter()
            .map(|(_, h)| h)
            .collect();
        if query_devices(&state, &handles).await?.devices.len() > limits::CHANNEL_DEVICES_MAX {
            return Err(bad(
                "channel_too_large",
                "the channel has too many members' devices for encryption",
            ));
        }
    }
    let changed =
        sqlx::query("UPDATE channels SET encrypted = true WHERE id = $1 AND NOT encrypted")
            .bind(row.id)
            .execute(&state.db)
            .await?
            .rows_affected()
            > 0;
    let row = super::users::fetch_channel(&state, row.id).await?;
    let mut channel = load_channel(&state, row).await?;
    if changed {
        match (guild_id, &access) {
            (Some(guild_id), _) => {
                state.bus.publish(
                    Topic::Guild(guild_id),
                    ServerEvent::ChannelUpdate(channel.clone()),
                );
                crate::audit::record(
                    &state,
                    guild_id,
                    me,
                    crate::audit::action::CHANNEL_UPDATE,
                    Some(channel_id),
                    &[("encrypted", "true")],
                )
                .await;
            }
            (None, ChannelAccess::Dm { participants }) => {
                for user in participants {
                    state.bus.publish(
                        Topic::User(*user),
                        ServerEvent::ChannelUpdate(channel.clone()),
                    );
                }
            }
            _ => {}
        }
    }
    if let ChannelAccess::Guild { access, .. } = &access {
        channel.my_permissions = Some(access.permissions);
    }
    Ok(Json(channel))
}

async fn group_state(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
) -> ApiResult<Json<GroupState>> {
    let dm = encrypted_channel(&state, channel_id, me).await?;
    let row: Option<(i64, String)> =
        sqlx::query_as("SELECT epoch, group_info FROM mls_groups WHERE channel_id = $1")
            .bind(dm.row.id)
            .fetch_optional(&state.db)
            .await?;
    Ok(Json(GroupState {
        group_id: group_id_b64(&state, channel_id, dm.is_dm()),
        epoch: row.as_ref().map(|(e, _)| *e as u64),
        group_info: row.map(|(_, g)| g),
    }))
}

/// Checks the device a local user claims to send from. Returns whether it is
/// known to be the user's.
async fn check_sender_device(
    state: &AppState,
    me: Snowflake,
    device_id: Snowflake,
) -> ApiResult<bool> {
    let home: Option<String> = sqlx::query_scalar("SELECT home_server FROM users WHERE id = $1")
        .bind(db_id(me))
        .fetch_one(&state.db)
        .await?;
    if home.is_some() {
        // Remote users' devices live on their home server; MLS
        // authenticates the real sender anyway.
        return Ok(false);
    }
    let exists: Option<i64> =
        sqlx::query_scalar("SELECT id FROM devices WHERE id = $1 AND user_id = $2")
            .bind(db_id(device_id))
            .bind(db_id(me))
            .fetch_optional(&state.db)
            .await?;
    exists
        .map(|_| true)
        .ok_or_else(|| bad("invalid_device", "unknown device"))
}

fn stale_epoch() -> ApiError {
    ApiError::conflict(
        "stale_epoch",
        "the group moved to a newer epoch; process pending messages and retry",
    )
}

/// How much a welcome may be larger than the group info of the same commit:
/// it repeats the group info and adds the secrets for each new device.
const WELCOME_BYTES_PER_DEVICE: usize = 8 * 1024;

/// Refused commits a device may send before it is blocked from sending any.
const FORGED_COMMITS: Rule = Rule::new(5, 5 * 60 * 60);

struct CommitCheck {
    before: Option<String>,
    commit: String,
    after: String,
}

impl CommitCheck {
    /// Returns the device that committed, if that can be told.
    fn run(&self) -> Result<Option<DeviceRef>, rookla_e2ee::Error> {
        let Some(before) = &self.before else {
            return verify::group_info(&self.after).map(|()| None);
        };
        match verify::commit(before, &self.commit, &self.after) {
            Ok(sender) => Ok(Some(sender)),
            // A group info stored before they were checked may be broken.
            // Then nothing can be compared, and a sound one repairs it.
            Err(_) if verify::group_info(before).is_err() => {
                verify::group_info(&self.after).map(|()| None)
            }
            Err(err) => Err(err),
        }
    }
}

/// `POST /channels/{id}/mls/commit`.
async fn commit(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
    Json(req): Json<CommitRequest>,
) -> ApiResult<(StatusCode, Json<CommitResponse>)> {
    state.rate_limit(&format!("keys:{me}"), state.config.limits.keys)?;
    let dm = encrypted_channel(&state, channel_id, me).await?;
    // Counted per user, so that nobody can use up another one's; per device
    // only where the device can't be made up.
    let forgeries = if check_sender_device(&state, me, req.device_id).await? {
        format!("forged-commits:{me}:{}", req.device_id)
    } else {
        format!("forged-commits:{me}")
    };
    if state.config.limits.enabled {
        state
            .limiter
            .peek(&forgeries, FORGED_COMMITS)
            .map_err(ApiError::rate_limited)?;
    }
    check_size(&req.commit, limits::MLS_HANDSHAKE_BYTES_MAX, "commit")?;
    check_size(
        &req.group_info,
        limits::MLS_HANDSHAKE_BYTES_MAX,
        "group_info",
    )?;

    let group_id = group_id(&state.config.server_name, channel_id, dm.is_dm());
    let framing = inspect::message(&req.commit)
        .filter(|f| f.kind == inspect::Kind::Commit)
        .ok_or_else(|| bad("invalid_commit", "not an MLS commit"))?;
    if framing.group_id != group_id {
        return Err(bad("invalid_commit", "commit for another group"));
    }
    // Apps up to 0.1.7 encrypt their commits, which can't be checked.
    if framing.private {
        return Err(bad(
            "unsigned_commit",
            "encrypted commits are not accepted: update the app",
        ));
    }
    let (info_group, info_epoch) = inspect::group_info(&req.group_info)
        .ok_or_else(|| bad("invalid_group_info", "not an MLS group info"))?;
    if info_group != group_id || info_epoch != framing.epoch + 1 {
        return Err(bad(
            "invalid_group_info",
            "group info does not follow the commit",
        ));
    }
    // The device limit: the group info carries the tree after the commit,
    // so this also catches external joins, whose adds the server can't
    // see otherwise.
    let members = inspect::group_info_members(&req.group_info)
        .ok_or_else(|| bad("invalid_group_info", "group info without ratchet tree"))?;
    if members.len() > dm.max_devices() {
        return Err(bad(
            "channel_too_large",
            "the conversation has reached its device limit",
        ));
    }

    // Welcome recipients must be devices of participants that are in the
    // group now.
    let mut recipients = Vec::with_capacity(req.welcome_recipients.len());
    match &req.welcome {
        Some(welcome) => {
            check_size(welcome, limits::MLS_HANDSHAKE_BYTES_MAX, "welcome")?;
            if !inspect::is_welcome(welcome) {
                return Err(bad("invalid_welcome", "not an MLS welcome"));
            }
            if req.welcome_recipients.is_empty() || req.welcome_recipients.len() > dm.max_devices()
            {
                return Err(bad("invalid_welcome", "invalid welcome recipients"));
            }
            let extra = WELCOME_BYTES_PER_DEVICE * (req.welcome_recipients.len() + 1);
            if welcome.len() > req.group_info.len() + extra {
                return Err(bad("invalid_welcome", "the welcome is too large"));
            }
            for recipient in &req.welcome_recipients {
                let user = dm
                    .local_id(&recipient.user)
                    .ok_or_else(|| bad("invalid_welcome", "recipient is not a participant"))?;
                if !members.iter().flatten().any(|m| m == recipient) {
                    return Err(bad("invalid_welcome", "recipient is not in the group"));
                }
                if !recipients.contains(&(user, recipient.device_id)) {
                    recipients.push((user, recipient.device_id));
                }
            }
        }
        None if !req.welcome_recipients.is_empty() => {
            return Err(bad("invalid_welcome", "recipients without a welcome"));
        }
        None => {}
    }

    // Checked before the group row is locked: the group info of an epoch
    // never changes, and the epoch is checked again below.
    let before: Option<(i64, String)> =
        sqlx::query_as("SELECT epoch, group_info FROM mls_groups WHERE channel_id = $1")
            .bind(dm.row.id)
            .fetch_optional(&state.db)
            .await?;
    if before.as_ref().map_or(0, |(epoch, _)| *epoch) != framing.epoch as i64 {
        return Err(stale_epoch());
    }
    let check = CommitCheck {
        // The state before the first commit isn't known.
        before: before.map(|(_, info)| info),
        commit: req.commit.clone(),
        after: req.group_info.clone(),
    };
    let checked = tokio::task::spawn_blocking(move || check.run())
        .await
        .map_err(anyhow::Error::from)?;
    let refused = match checked {
        Ok(Some(sender)) if dm.local_id(&sender.user) != Some(me) => {
            Some("another user's commit".to_owned())
        }
        Ok(Some(sender)) if sender.device_id != req.device_id => {
            Some("another device's commit".to_owned())
        }
        Ok(_) => None,
        Err(err) => Some(err.to_string()),
    };
    if let Some(reason) = refused {
        // Apps don't produce these: a device that keeps trying is stopped
        // from changing groups for a while.
        tracing::warn!(user = %me, device = %req.device_id, channel = %channel_id, reason, "refused an MLS commit");
        state.rate_limit(&forgeries, FORGED_COMMITS)?;
        return Err(bad("invalid_commit", "the commit doesn't fit the group"));
    }

    let mut tx = state.db.begin().await?;
    let current: Option<i64> =
        sqlx::query_scalar("SELECT epoch FROM mls_groups WHERE channel_id = $1 FOR UPDATE")
            .bind(dm.row.id)
            .fetch_optional(&mut *tx)
            .await?;
    let epoch = framing.epoch as i64;
    match current {
        None if epoch == 0 => {
            let inserted = sqlx::query(
                "INSERT INTO mls_groups (channel_id, epoch, group_info) VALUES ($1, 1, $2)
                 ON CONFLICT DO NOTHING",
            )
            .bind(dm.row.id)
            .bind(&req.group_info)
            .execute(&mut *tx)
            .await?;
            if inserted.rows_affected() == 0 {
                return Err(stale_epoch());
            }
        }
        Some(current) if current == epoch => {
            sqlx::query(
                "UPDATE mls_groups SET epoch = epoch + 1, group_info = $2, updated_at = now()
                 WHERE channel_id = $1",
            )
            .bind(dm.row.id)
            .bind(&req.group_info)
            .execute(&mut *tx)
            .await?;
        }
        _ => return Err(stale_epoch()),
    }
    // The id is generated while the group row is locked, so ids follow
    // the order of epochs.
    let message_id = state.ids.next();
    sqlx::query(
        "INSERT INTO messages (id, channel_id, author_id, content, mls_kind, mls_data, mls_epoch,
                               sender_device)
         VALUES ($1, $2, $3, '', $4, $5, $6, $7)",
    )
    .bind(db_id(message_id))
    .bind(dm.row.id)
    .bind(db_id(me))
    .bind(MLS_COMMIT)
    .bind(&req.commit)
    .bind(epoch)
    .bind(db_id(req.device_id))
    .execute(&mut *tx)
    .await?;
    let mut welcomes = Vec::with_capacity(recipients.len());
    if let Some(welcome) = &req.welcome {
        sqlx::query(
            "INSERT INTO mls_welcome_data (commit_message_id, channel_id, data)
             VALUES ($1, $2, $3)",
        )
        .bind(db_id(message_id))
        .bind(dm.row.id)
        .bind(welcome)
        .execute(&mut *tx)
        .await?;
        for (user, device_id) in recipients {
            let id = state.ids.next();
            sqlx::query(
                "INSERT INTO mls_welcomes (id, channel_id, user_id, device_id, commit_message_id)
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(db_id(id))
            .bind(dm.row.id)
            .bind(db_id(user))
            .bind(db_id(device_id))
            .bind(db_id(message_id))
            .execute(&mut *tx)
            .await?;
            welcomes.push((
                user,
                PendingWelcome {
                    id,
                    channel_id,
                    device_id,
                    // Up to a megabyte for each device: fetched on demand.
                    welcome: String::new(),
                    commit_message_id: message_id,
                },
            ));
        }
    }
    // Loaded before the commit counts: once it does, everyone has to hear of
    // it, or they lose track of the group.
    let message =
        super::messages::load_complete(&state, &mut tx, channel_id, message_id, None).await?;
    if let Err(err) = tx.commit().await {
        // The connection may have broken after the database was done.
        let stored: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM messages WHERE id = $1)")
                .bind(db_id(message_id))
                .fetch_one(&state.db)
                .await?;
        if !stored {
            return Err(err.into());
        }
    }
    dm.publish(&state, ServerEvent::MessageCreate(message));
    for (user, welcome) in welcomes {
        state
            .bus
            .publish(Topic::User(user), ServerEvent::MlsWelcome(welcome));
    }
    Ok((
        StatusCode::CREATED,
        Json(CommitResponse {
            message_id,
            epoch: framing.epoch + 1,
        }),
    ))
}

/// Validates an encrypted application message and stores it. Called by
/// the normal send endpoint for encrypted channels.
pub async fn store_application_message(
    state: &AppState,
    tx: &mut sqlx::PgConnection,
    channel_id: Snowflake,
    me: Snowflake,
    message: &rookla_proto::api::EncryptedMessageRequest,
    dm: bool,
) -> ApiResult<Snowflake> {
    let data = message.data.as_str();
    let device_id = message.device_id;
    let edit = message.edit;
    check_size(data, limits::MLS_APPLICATION_BYTES_MAX, "data")?;
    // Every message commits to its body, so reports can be verified.
    let franking_tag = message.franking_tag.as_deref().ok_or_else(|| {
        bad(
            "franking_required",
            "encrypted messages need a franking tag",
        )
    })?;
    if rookla_e2ee::franking::decode(franking_tag).is_none() {
        return Err(bad("invalid_franking", "malformed franking tag"));
    }
    check_sender_device(state, me, device_id).await?;
    let framing = inspect::message(data)
        .filter(|f| f.kind == inspect::Kind::Application && f.private)
        .ok_or_else(|| {
            bad(
                "invalid_message",
                "not an encrypted MLS application message",
            )
        })?;
    if framing.group_id != group_id(&state.config.server_name, channel_id, dm) {
        return Err(bad("invalid_message", "message for another group"));
    }
    let current: i64 =
        sqlx::query_scalar("SELECT epoch FROM mls_groups WHERE channel_id = $1 FOR UPDATE")
            .bind(db_id(channel_id))
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::conflict("no_group", "the channel has no MLS group yet"))?;
    let epoch = framing.epoch as i64;
    if epoch > current || epoch + (limits::PAST_EPOCHS as i64) < current {
        return Err(stale_epoch());
    }
    let id = state.ids.next();
    sqlx::query(
        "INSERT INTO messages (id, channel_id, author_id, content, mls_kind, mls_data, mls_epoch,
                               sender_device, mls_edit, franking_tag)
         VALUES ($1, $2, $3, '', $4, $5, $6, $7, $8, $9)",
    )
    .bind(db_id(id))
    .bind(db_id(channel_id))
    .bind(db_id(me))
    .bind(MLS_APPLICATION)
    .bind(data)
    .bind(epoch)
    .bind(db_id(device_id))
    .bind(edit)
    .bind(franking_tag)
    .execute(&mut *tx)
    .await?;
    Ok(id)
}

/// Builds the encrypted part of a stored message.
pub fn encrypted_content(
    kind: Option<i16>,
    data: Option<String>,
    epoch: Option<i64>,
    device: Option<i64>,
) -> Option<EncryptedContent> {
    Some(EncryptedContent {
        kind: match kind? {
            MLS_COMMIT => EncryptedKind::Commit,
            _ => EncryptedKind::Application,
        },
        data: data?,
        device_id: sf(device?),
        epoch: epoch? as u64,
        edit: false,
        franking_tag: None,
    })
}

// --------------------------------------------------------------- welcomes

async fn list_welcomes(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(query): Query<WelcomeQuery>,
) -> ApiResult<Json<Vec<PendingWelcome>>> {
    let limit = query
        .limit
        .unwrap_or(limits::WELCOMES_PER_PAGE)
        .clamp(1, limits::WELCOMES_PER_PAGE);
    let rows: Vec<(i64, i64, i64, String, i64)> = sqlx::query_as(
        "SELECT w.id, w.channel_id, w.device_id, d.data, w.commit_message_id
         FROM mls_welcomes w JOIN mls_welcome_data d USING (commit_message_id)
         WHERE w.user_id = $1 AND w.id > $2
           AND ($3::BIGINT IS NULL OR w.device_id = $3)
           AND ($4::BIGINT IS NULL OR w.channel_id = $4)
         ORDER BY w.id LIMIT $5",
    )
    .bind(db_id(me))
    .bind(query.after.map(db_id).unwrap_or(0))
    .bind(query.device_id.map(db_id))
    .bind(query.channel_id.map(db_id))
    .bind(i64::from(limit))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(
                |(id, channel_id, device_id, welcome, commit)| PendingWelcome {
                    id: sf(id),
                    channel_id: sf(channel_id),
                    device_id: sf(device_id),
                    welcome,
                    commit_message_id: sf(commit),
                },
            )
            .collect(),
    ))
}

async fn delete_welcome(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(welcome_id): Path<Snowflake>,
) -> ApiResult<StatusCode> {
    let commit: Option<i64> = sqlx::query_scalar(
        "DELETE FROM mls_welcomes WHERE id = $1 AND user_id = $2 RETURNING commit_message_id",
    )
    .bind(db_id(welcome_id))
    .bind(db_id(me))
    .fetch_optional(&state.db)
    .await?;
    if let Some(commit) = commit {
        sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM mls_welcome_data w WHERE w.commit_message_id = $1 AND {UNUSED_WELCOME}"
        )))
        .bind(commit)
        .execute(&state.db)
        .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

// ----------------------------------------------------------------- backup

async fn backup_info(state: &AppState, me: Snowflake) -> ApiResult<Option<BackupInfo>> {
    let row: Option<(i64, String, OffsetDateTime)> =
        sqlx::query_as("SELECT version, key_check, created_at FROM key_backups WHERE user_id = $1")
            .bind(db_id(me))
            .fetch_optional(&state.db)
            .await?;
    Ok(row.map(|(version, key_check, created_at)| BackupInfo {
        version: sf(version),
        key_check,
        created_at,
    }))
}

async fn get_backup(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<BackupInfo>> {
    local_user(&state, me).await?;
    backup_info(&state, me)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::not_found("backup"))
}

/// `PUT /users/@me/backup`: starts a new backup. An existing one is only
/// replaced if the client names its version, so a device that doesn't know
/// of it can't delete it (its entries go: they are sealed with the old key).
async fn create_backup(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<CreateBackupRequest>,
) -> ApiResult<Json<BackupInfo>> {
    state.rate_limit(&format!("keys:{me}"), state.config.limits.keys)?;
    local_user(&state, me).await?;
    let check_ok = URL_SAFE_NO_PAD
        .decode(&req.key_check)
        .is_ok_and(|c| c.len() == 16);
    if !check_ok {
        return Err(bad("invalid_key_check", "invalid key check"));
    }
    let version = state.ids.next();
    let mut tx = state.db.begin().await?;
    if let Some(replaces) = req.replaces {
        sqlx::query("DELETE FROM key_backups WHERE user_id = $1 AND version = $2")
            .bind(db_id(me))
            .bind(db_id(replaces))
            .execute(&mut *tx)
            .await?;
    }
    let created = sqlx::query(
        "INSERT INTO key_backups (user_id, version, key_check) VALUES ($1, $2, $3)
         ON CONFLICT (user_id) DO NOTHING",
    )
    .bind(db_id(me))
    .bind(db_id(version))
    .bind(&req.key_check)
    .execute(&mut *tx)
    .await?;
    if created.rows_affected() == 0 {
        return Err(ApiError::conflict(
            "backup_exists",
            "there is another backup already",
        ));
    }
    tx.commit().await?;
    backup_info(&state, me)
        .await?
        .map(Json)
        .ok_or_else(ApiError::internal)
}

async fn delete_backup(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<StatusCode> {
    sqlx::query("DELETE FROM key_backups WHERE user_id = $1")
        .bind(db_id(me))
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// What one entry counts towards the backup quota, in bytes: its text plus a
/// flat amount for the row, so tiny entries aren't free. The migration that
/// added `key_backups.bytes` uses the same formula.
const BACKUP_ENTRY_SIZE: &str = "(octet_length(data) + octet_length(server) + 100)::BIGINT";

/// Locks a user's backup until the transaction ends, so `bytes` stays the
/// sum of its entries. Returns its version and size.
async fn lock_backup(
    conn: &mut sqlx::PgConnection,
    me: Snowflake,
) -> ApiResult<Option<(i64, i64)>> {
    Ok(sqlx::query_as(
        "SELECT version, bytes FROM key_backups WHERE user_id = $1 FOR NO KEY UPDATE",
    )
    .bind(db_id(me))
    .fetch_optional(conn)
    .await?)
}

async fn upload_backup_entries(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<UploadBackupRequest>,
) -> ApiResult<StatusCode> {
    state.rate_limit(&format!("keys:{me}"), state.config.limits.keys)?;
    if req.entries.len() > limits::BACKUP_ENTRIES_PER_UPLOAD {
        return Err(bad("too_many_entries", "too many backup entries"));
    }
    for entry in &req.entries {
        check_size(&entry.data, limits::BACKUP_ENTRY_BYTES_MAX, "data")?;
        rookla_proto::user_id::validate_server_name(&entry.server)
            .map_err(|_| bad("invalid_field", "invalid server name"))?;
    }
    let mut tx = state.db.begin().await?;
    let bytes = match lock_backup(&mut tx, me).await? {
        Some((version, bytes)) if version == db_id(req.version) => bytes,
        _ => {
            return Err(ApiError::conflict(
                "backup_version",
                "the backup was replaced; reload it",
            ))
        }
    };
    let mut added = 0i64;
    for entry in &req.entries {
        // `old` still sees the row as it was before the upsert.
        added += sqlx::query_scalar::<_, i64>(AssertSqlSafe(format!(
            "WITH old AS (
                 SELECT {BACKUP_ENTRY_SIZE} AS size FROM backup_entries
                 WHERE user_id = $1 AND server = $2 AND channel_id = $3 AND message_id = $4
             ), new AS (
                 INSERT INTO backup_entries (user_id, server, channel_id, message_id, data)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (user_id, server, channel_id, message_id)
                 DO UPDATE SET data = EXCLUDED.data
                 RETURNING {BACKUP_ENTRY_SIZE} AS size
             )
             SELECT (SELECT size FROM new) - COALESCE((SELECT size FROM old), 0)"
        )))
        .bind(db_id(me))
        .bind(&entry.server)
        .bind(db_id(entry.channel_id))
        .bind(db_id(entry.message_id))
        .bind(&entry.data)
        .fetch_one(&mut *tx)
        .await?;
    }
    // Replacing entries with smaller ones is always possible, also when the
    // quota was lowered. Not 413: clients take that for a batch to split.
    let full = state
        .config
        .uploads
        .backup_quota
        .is_some_and(|quota| (bytes + added).max(0) as u64 > quota);
    if full && added > 0 {
        return Err(ApiError::conflict("backup_full", "your key backup is full"));
    }
    sqlx::query("UPDATE key_backups SET bytes = bytes + $2 WHERE user_id = $1")
        .bind(db_id(me))
        .bind(added)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /users/@me/backup/entries`: drops backed-up copies of deleted
/// messages. Works without the backup key.
async fn delete_backup_entries(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<DeleteBackupEntriesRequest>,
) -> ApiResult<StatusCode> {
    state.rate_limit(&format!("keys:{me}"), state.config.limits.keys)?;
    if req.message_ids.len() > limits::BACKUP_ENTRIES_PER_UPLOAD {
        return Err(bad("too_many_entries", "too many backup entries"));
    }
    let ids: Vec<i64> = req.message_ids.iter().map(|id| db_id(*id)).collect();
    let mut tx = state.db.begin().await?;
    if lock_backup(&mut tx, me).await?.is_none() {
        return Ok(StatusCode::NO_CONTENT);
    }
    sqlx::query(AssertSqlSafe(format!(
        "WITH gone AS (
             DELETE FROM backup_entries
             WHERE user_id = $1 AND server = $2 AND channel_id = $3 AND message_id = ANY($4)
             RETURNING {BACKUP_ENTRY_SIZE} AS size
         )
         UPDATE key_backups SET bytes = bytes - COALESCE((SELECT sum(size) FROM gone), 0)::BIGINT
         WHERE user_id = $1"
    )))
    .bind(db_id(me))
    .bind(&req.server)
    .bind(db_id(req.channel_id))
    .bind(&ids)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /channels/{id}/mls/deleted?after=&limit=`: encrypted messages
/// deleted in the channel (oldest first), so clients drop their copies.
async fn tombstones(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
    Query(query): Query<TombstoneQuery>,
) -> ApiResult<Json<Vec<Tombstone>>> {
    let channel = encrypted_channel(&state, channel_id, me).await?;
    let limit = query
        .limit
        .unwrap_or(limits::TOMBSTONES_PER_PAGE)
        .clamp(1, limits::TOMBSTONES_PER_PAGE);
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT id, message_id FROM message_tombstones
         WHERE channel_id = $1 AND id > $2 ORDER BY id LIMIT $3",
    )
    .bind(channel.row.id)
    .bind(query.after.unwrap_or(0))
    .bind(i64::from(limit))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, message_id)| Tombstone {
                id,
                message_id: sf(message_id),
            })
            .collect(),
    ))
}

async fn backup_entries(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(q): Query<BackupQuery>,
) -> ApiResult<Json<Vec<BackupEntry>>> {
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let before = q.before.map(db_id).unwrap_or(i64::MAX);
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT message_id, data FROM backup_entries
         WHERE user_id = $1 AND server = $2 AND channel_id = $3 AND message_id < $4
         ORDER BY message_id DESC LIMIT $5",
    )
    .bind(db_id(me))
    .bind(&q.server)
    .bind(db_id(q.channel_id))
    .bind(before)
    .bind(i64::from(limit))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|(message_id, data)| BackupEntry {
                server: q.server.clone(),
                channel_id: q.channel_id,
                message_id: sf(message_id),
                data,
            })
            .collect(),
    ))
}
