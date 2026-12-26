//! Push notifications for mobile devices (see `rookla_proto::push`).
//!
//! - Devices register with their user's home server
//!   (`/users/@me/push-devices`), bound to the session that registered them.
//! - The server hosting a channel decides who gets notified ([`notify`]):
//!   its own users directly, users of other servers through a signed
//!   `POST /s2s/push` to their home server.
//! - The home server encrypts the notification per device (RFC 8291) and
//!   sends it to the configured push gateway (FCM) or to the device's
//!   UnifiedPush endpoint.
//!
//! Operators choose what their users may use: `ROOKLA_PUSH_GATEWAY`
//! (default off) and `ROOKLA_PUSH_UNIFIEDPUSH` (default on). With both off
//! nothing is pushed and notices from other servers are ignored.

pub mod notify;
pub mod webpush;

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::Context;
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rookla_proto::federation::Empty;
use rookla_proto::gateway::PresenceStatus;
use rookla_proto::push::{
    GatewayPushRequest, MovePushDeviceRequest, PushDevice, PushEvent, PushKind, PushNotice,
    PushNotification, PushUrgency, RegisterPushDeviceRequest, GATEWAY_PAYLOAD_MAX,
    PUSH_NOTICE_MAX_USERS,
};
use rookla_proto::Snowflake;
use time::OffsetDateTime;

use crate::auth::AuthSession;
use crate::error::{ApiError, ApiResult};
use crate::federation::s2s;
use crate::state::{db_id, sf, AppState};

/// Most devices one user may register.
pub const DEVICES_MAX: i64 = 10;
/// Longest FCM token or UnifiedPush URL accepted.
const ENDPOINT_MAX: usize = 2048;
const GATEWAY_TIMEOUT: Duration = Duration::from_secs(10);

/// What the operator allows.
#[derive(Debug, Clone, Default)]
pub struct PushConfig {
    /// Base URL of the push gateway for FCM (`ROOKLA_PUSH_GATEWAY`, e.g.
    /// `https://push.rookla.org`); `None` = no FCM pushes.
    pub gateway: Option<String>,
    /// Whether devices may use UnifiedPush (`ROOKLA_PUSH_UNIFIEDPUSH`).
    pub unifiedpush: bool,
}

impl PushConfig {
    pub fn from_env() -> anyhow::Result<Self> {
        let gateway = match std::env::var("ROOKLA_PUSH_GATEWAY") {
            Ok(v) if !v.trim().is_empty() && v.trim() != "off" => {
                let url = v.trim().trim_end_matches('/').to_owned();
                let parsed = reqwest::Url::parse(&url).context("invalid ROOKLA_PUSH_GATEWAY")?;
                anyhow::ensure!(
                    matches!(parsed.scheme(), "https" | "http"),
                    "ROOKLA_PUSH_GATEWAY must be an http(s) URL"
                );
                Some(url)
            }
            _ => None,
        };
        let unifiedpush = match std::env::var("ROOKLA_PUSH_UNIFIEDPUSH") {
            Ok(v) => match v.trim() {
                "on" | "" => true,
                "off" => false,
                other => anyhow::bail!("ROOKLA_PUSH_UNIFIEDPUSH must be on or off, got {other:?}"),
            },
            Err(_) => true,
        };
        Ok(Self {
            gateway,
            unifiedpush,
        })
    }

    /// The kinds devices may register, as announced in `READY`.
    pub fn kinds(&self) -> Vec<PushKind> {
        let mut kinds = Vec::new();
        if self.gateway.is_some() {
            kinds.push(PushKind::Fcm);
        }
        if self.unifiedpush {
            kinds.push(PushKind::UnifiedPush);
        }
        kinds
    }

    pub fn allows(&self, kind: PushKind) -> bool {
        match kind {
            PushKind::Fcm => self.gateway.is_some(),
            PushKind::UnifiedPush => self.unifiedpush,
        }
    }

    pub fn enabled(&self) -> bool {
        self.gateway.is_some() || self.unifiedpush
    }
}

fn kind_to_db(kind: PushKind) -> i16 {
    match kind {
        PushKind::Fcm => 0,
        PushKind::UnifiedPush => 1,
    }
}

fn kind_from_db(kind: i16) -> Option<PushKind> {
    match kind {
        0 => Some(PushKind::Fcm),
        1 => Some(PushKind::UnifiedPush),
        _ => None,
    }
}

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/users/@me/push-devices", get(list).post(register))
        .route("/users/@me/push-devices/{id}", delete(remove))
        .route("/push-devices/endpoint", put(move_endpoint))
        .route("/s2s/push", post(receive_notice))
}

fn unavailable() -> ApiError {
    ApiError::bad_request(
        "push_unavailable",
        "this server does not offer this kind of push notifications",
    )
}

/// Only accounts of this server have devices here; users of other servers
/// register with their own home server.
async fn require_local(state: &AppState, user: Snowflake) -> ApiResult<()> {
    let home: Option<Option<String>> =
        sqlx::query_scalar("SELECT home_server FROM users WHERE id = $1")
            .bind(db_id(user))
            .fetch_optional(&state.db)
            .await?;
    match home {
        Some(None) => Ok(()),
        _ => Err(ApiError::bad_request(
            "not_home_server",
            "register push devices with your home server",
        )),
    }
}

fn decode_key(value: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(value.trim_end_matches('=')).ok()
}

/// Checks a UnifiedPush endpoint: an absolute https URL (http only in
/// insecure dev mode). The address is checked again on every push.
fn valid_unifiedpush_endpoint(state: &AppState, endpoint: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(endpoint) else {
        return false;
    };
    let scheme_ok = url.scheme() == "https"
        || (url.scheme() == "http" && state.config.federation.insecure_http);
    scheme_ok && url.host_str().is_some() && url.username().is_empty()
}

/// Checks a registration; returns its decoded keys.
fn check_registration(
    state: &AppState,
    req: &RegisterPushDeviceRequest,
) -> ApiResult<(Vec<u8>, Vec<u8>)> {
    if !state.config.push.allows(req.kind) {
        return Err(unavailable());
    }
    let endpoint = req.endpoint.trim();
    if endpoint.is_empty()
        || endpoint.len() > ENDPOINT_MAX
        || endpoint.chars().any(char::is_control)
        || (req.kind == PushKind::UnifiedPush && !valid_unifiedpush_endpoint(state, endpoint))
    {
        return Err(ApiError::bad_request(
            "invalid_endpoint",
            "invalid push endpoint",
        ));
    }
    match (decode_key(&req.p256dh), decode_key(&req.auth)) {
        (Some(p256dh), Some(auth)) if webpush::validate_keys(&p256dh, &auth) => Ok((p256dh, auth)),
        _ => Err(ApiError::bad_request("invalid_keys", "invalid push keys")),
    }
}

/// `PUT /push-devices/endpoint`: see [`MovePushDeviceRequest`].
async fn move_endpoint(
    State(state): State<Arc<AppState>>,
    crate::auth::ClientIp(ip): crate::auth::ClientIp,
    Json(req): Json<MovePushDeviceRequest>,
) -> ApiResult<StatusCode> {
    use sha2::{Digest, Sha256};
    state.rate_limit(&format!("push-move:{ip}"), state.config.limits.refresh)?;
    let (p256dh, auth) = check_registration(&state, &req.new)?;
    let kind = kind_to_db(req.new.kind);
    let given = decode_key(&req.auth).unwrap_or_default();
    let mut tx = state.db.begin().await?;
    let find = "SELECT id, user_id, auth FROM push_devices WHERE kind = $1 AND endpoint = $2";
    let device: Option<(i64, i64, Vec<u8>)> = sqlx::query_as(find)
        .bind(kind)
        .bind(req.endpoint.trim())
        .fetch_optional(&mut *tx)
        .await?;
    // Digests, so that the time taken tells nothing about the secret.
    let proven = |device: Option<(i64, i64, Vec<u8>)>| {
        device
            .filter(|(_, _, secret)| Sha256::digest(secret) == Sha256::digest(&given))
            .ok_or_else(|| ApiError::not_found("device"))
    };
    let (_, user, _) = proven(device)?;
    // In turn with `register`, which may have changed the device meanwhile.
    sqlx::query("SELECT id FROM users WHERE id = $1 FOR UPDATE")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    let device: Option<(i64, i64, Vec<u8>)> = sqlx::query_as(find)
        .bind(kind)
        .bind(req.endpoint.trim())
        .fetch_optional(&mut *tx)
        .await?;
    let (id, owner, _) = proven(device)?;
    if owner != user {
        return Err(ApiError::not_found("device"));
    }
    let moved = sqlx::query(
        "UPDATE push_devices SET endpoint = $3, p256dh = $4, auth = $5
         WHERE id = $1 AND NOT EXISTS (SELECT 1 FROM push_devices
             WHERE kind = $2 AND endpoint = $3 AND id <> $1)",
    )
    .bind(id)
    .bind(kind)
    .bind(req.new.endpoint.trim())
    .bind(&p256dh)
    .bind(&auth)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if moved == 0 {
        // The app registered the new endpoint itself: the old one is done.
        sqlx::query("DELETE FROM push_devices WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /users/@me/push-devices`: registers a device for the current
/// session. The same endpoint registered again (also by another account)
/// moves to this session with the new keys.
async fn register(
    State(state): State<Arc<AppState>>,
    session: AuthSession,
    Json(req): Json<RegisterPushDeviceRequest>,
) -> ApiResult<(StatusCode, Json<PushDevice>)> {
    let me = session.user;
    let session_id = session.session.ok_or_else(|| {
        ApiError::bad_request("session_required", "log in again to enable notifications")
    })?;
    require_local(&state, me).await?;
    let (p256dh, auth) = check_registration(&state, &req)?;
    let endpoint = req.endpoint.trim();

    let mut tx = state.db.begin().await?;
    // Serialize registrations of one user so the device limit holds.
    sqlx::query("SELECT id FROM users WHERE id = $1 FOR UPDATE")
        .bind(db_id(me))
        .execute(&mut *tx)
        .await?;
    // Devices of ended sessions get nothing and mustn't take up places.
    sqlx::query(
        "DELETE FROM push_devices d WHERE d.user_id = $1
             AND NOT EXISTS (SELECT 1 FROM refresh_tokens r
                 WHERE r.family_id = d.session_id AND r.used_at IS NULL AND r.expires_at > now())",
    )
    .bind(db_id(me))
    .execute(&mut *tx)
    .await?;
    let existing: Option<i64> =
        sqlx::query_scalar("SELECT id FROM push_devices WHERE kind = $1 AND endpoint = $2")
            .bind(kind_to_db(req.kind))
            .bind(endpoint)
            .fetch_optional(&mut *tx)
            .await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM push_devices WHERE user_id = $1 AND id IS DISTINCT FROM $2",
    )
    .bind(db_id(me))
    .bind(existing)
    .fetch_one(&mut *tx)
    .await?;
    if count >= DEVICES_MAX {
        return Err(ApiError::bad_request(
            "too_many_devices",
            format!("at most {DEVICES_MAX} devices can receive notifications"),
        ));
    }
    let id = existing.map(sf).unwrap_or_else(|| state.ids.next());
    let created_at: OffsetDateTime = sqlx::query_scalar(
        "INSERT INTO push_devices (id, user_id, session_id, kind, endpoint, p256dh, auth)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (kind, endpoint) DO UPDATE SET user_id = $2, session_id = $3,
             p256dh = $6, auth = $7, created_at = now()
         RETURNING created_at",
    )
    .bind(db_id(id))
    .bind(db_id(me))
    .bind(db_id(session_id))
    .bind(kind_to_db(req.kind))
    .bind(endpoint)
    .bind(&p256dh)
    .bind(&auth)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    let status = if existing.is_some() {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((
        status,
        Json(PushDevice {
            id,
            kind: req.kind,
            created_at,
            current: true,
        }),
    ))
}

/// `GET /users/@me/push-devices`: the user's devices with a live session.
async fn list(
    State(state): State<Arc<AppState>>,
    session: AuthSession,
) -> ApiResult<Json<Vec<PushDevice>>> {
    let rows: Vec<(i64, i16, i64, OffsetDateTime)> = sqlx::query_as(
        "SELECT d.id, d.kind, d.session_id, d.created_at FROM push_devices d
         WHERE d.user_id = $1 AND EXISTS (SELECT 1 FROM refresh_tokens r
             WHERE r.family_id = d.session_id AND r.used_at IS NULL AND r.expires_at > now())
         ORDER BY d.id",
    )
    .bind(db_id(session.user))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .filter_map(|(id, kind, sess, created_at)| {
                Some(PushDevice {
                    id: sf(id),
                    kind: kind_from_db(kind)?,
                    created_at,
                    current: session.session.map(db_id) == Some(sess),
                })
            })
            .collect(),
    ))
}

/// `DELETE /users/@me/push-devices/{id}`.
async fn remove(
    State(state): State<Arc<AppState>>,
    session: AuthSession,
    Path(id): Path<Snowflake>,
) -> ApiResult<StatusCode> {
    let deleted = sqlx::query("DELETE FROM push_devices WHERE id = $1 AND user_id = $2")
        .bind(db_id(id))
        .bind(db_id(session.user))
        .execute(&state.db)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::not_found("device"));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Forgets devices whose session ended (run with the token cleanup).
pub async fn purge_stale(db: impl sqlx::PgExecutor<'_>) -> ApiResult<u64> {
    let result = sqlx::query(
        "DELETE FROM push_devices d WHERE NOT EXISTS (SELECT 1 FROM refresh_tokens r
             WHERE r.family_id = d.session_id AND r.used_at IS NULL AND r.expires_at > now())",
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected())
}

/// `POST /s2s/push` (signed): another server asks this one to notify some
/// of its users. Only accepted for users who have used the origin server
/// (it is in their `federation_peers`) and only for the origin's channels.
async fn receive_notice(
    State(state): State<Arc<AppState>>,
    crate::auth::ClientIp(ip): crate::auth::ClientIp,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Empty>> {
    if !state.config.push.enabled() {
        return Ok(Json(Empty {}));
    }
    state.rate_limit(&format!("s2s-ip:{ip}"), state.config.limits.federation)?;
    let origin = s2s::verify(&state, &method, uri.path(), &headers, &body).await?;
    state.rate_limit(&format!("s2s:{origin}"), state.config.limits.federation)?;
    let notice: PushNotice = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("invalid_body", "invalid push notice"))?;
    if notice.notification.server != origin || notice.users.len() > PUSH_NOTICE_MAX_USERS {
        return Err(ApiError::bad_request("invalid_body", "invalid push notice"));
    }
    let own = &state.config.server_name;
    let names: Vec<&str> = notice
        .users
        .iter()
        .filter(|u| u.server_name() == own)
        .map(|u| u.localpart())
        .collect();
    let users: Vec<i64> = sqlx::query_scalar(
        "SELECT u.id FROM users u JOIN federation_peers p ON p.user_id = u.id AND p.server = $2
         WHERE u.username = ANY($1) AND u.home_server IS NULL AND u.deleted_at IS NULL",
    )
    .bind(&names)
    .bind(&origin)
    .fetch_all(&state.db)
    .await?;
    let users: Vec<Snowflake> = users.into_iter().map(sf).collect();
    let mut notification = notice.notification;
    notification.body = notification.body.map(|b| notify::shorten(&b));
    // Accepted: the origin mustn't wait for slow gateways. If it gave up, it
    // would tell the users' clients to notify themselves as well.
    tokio::spawn(async move { deliver(&state, &users, &notification).await });
    Ok(Json(Empty {}))
}

#[derive(sqlx::FromRow)]
struct DeviceRow {
    id: i64,
    kind: i16,
    endpoint: String,
    p256dh: Vec<u8>,
    auth: Vec<u8>,
}

fn http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(GATEWAY_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("HTTP client")
    })
}

/// How urgent and how long-lived a notification is.
fn delivery(n: &PushNotification) -> (PushUrgency, u32) {
    match n.event {
        PushEvent::Call => (PushUrgency::High, 30),
        PushEvent::Message if n.guild_id.is_none() || n.mention => (PushUrgency::High, 86_400),
        PushEvent::Message => (PushUrgency::Normal, 86_400),
    }
}

/// Pushes a notification to every device of the given local users. Users
/// in Do Not Disturb and users who blocked the author are skipped. Failures are logged, never returned:
/// a lost push must not fail the action that caused it.
pub async fn deliver(state: &AppState, users: &[Snowflake], n: &PushNotification) {
    if users.is_empty() || !state.config.push.enabled() {
        return;
    }
    let users: Vec<i64> = users
        .iter()
        .filter(|u| state.presence.status(**u) != PresenceStatus::Dnd)
        .map(|u| db_id(*u))
        .collect();
    let kinds: Vec<i16> = state
        .config
        .push
        .kinds()
        .into_iter()
        .map(kind_to_db)
        .collect();
    let devices: Vec<DeviceRow> = match sqlx::query_as(
        "SELECT d.id, d.kind, d.endpoint, d.p256dh, d.auth FROM push_devices d
         WHERE d.user_id = ANY($1) AND d.kind = ANY($2)
           AND EXISTS (SELECT 1 FROM refresh_tokens r WHERE r.family_id = d.session_id
                       AND r.used_at IS NULL AND r.expires_at > now())
           AND NOT EXISTS (SELECT 1 FROM user_blocks b
                           WHERE b.user_id = d.user_id AND b.blocked_handle = $3)",
    )
    .bind(&users)
    .bind(&kinds)
    .bind(n.author.id.to_string())
    .fetch_all(&state.db)
    .await
    {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!(error = %e, "loading push devices failed");
            return;
        }
    };
    if devices.is_empty() {
        return;
    }
    let plaintext = match serde_json::to_vec(n) {
        Ok(p) => p,
        Err(_) => return,
    };
    let (urgency, ttl) = delivery(n);
    let sends = devices
        .into_iter()
        .map(|d| send_to_device(state, d, &plaintext, urgency, ttl));
    futures_util::future::join_all(sends).await;
}

async fn send_to_device(
    state: &AppState,
    device: DeviceRow,
    plaintext: &[u8],
    urgency: PushUrgency,
    ttl: u32,
) {
    let body = match webpush::encrypt(&device.p256dh, &device.auth, plaintext) {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(device = device.id, error = %e, "push encryption failed");
            return;
        }
    };
    let gone = match kind_from_db(device.kind) {
        Some(PushKind::Fcm) => send_fcm(state, &device, body, urgency, ttl).await,
        Some(PushKind::UnifiedPush) => send_unifiedpush(state, &device, body, urgency, ttl).await,
        None => false,
    };
    if gone {
        tracing::debug!(device = device.id, "push endpoint gone, removing device");
        // Unless it has a new endpoint by now.
        if let Err(e) = sqlx::query("DELETE FROM push_devices WHERE id = $1 AND endpoint = $2")
            .bind(device.id)
            .bind(&device.endpoint)
            .execute(&state.db)
            .await
        {
            tracing::warn!(error = %e, "removing push device failed");
        }
    }
}

/// Sends through the push gateway. Returns whether the token is gone.
async fn send_fcm(
    state: &AppState,
    device: &DeviceRow,
    body: Vec<u8>,
    urgency: PushUrgency,
    ttl: u32,
) -> bool {
    let Some(gateway) = &state.config.push.gateway else {
        return false;
    };
    if body.len() > GATEWAY_PAYLOAD_MAX {
        tracing::warn!(device = device.id, "push payload too large for the gateway");
        return false;
    }
    let request = GatewayPushRequest {
        token: device.endpoint.clone(),
        payload: URL_SAFE_NO_PAD.encode(body),
        urgency,
        ttl,
    };
    match http_client()
        .post(format!("{gateway}/v1/push"))
        .json(&request)
        .send()
        .await
    {
        Ok(r) if r.status() == StatusCode::GONE => true,
        Ok(r) if r.status().is_success() => false,
        Ok(r) => {
            tracing::warn!(status = %r.status(), "push gateway rejected a push");
            false
        }
        Err(e) => {
            tracing::warn!(error = %e, "push gateway unreachable");
            false
        }
    }
}

/// Posts to a UnifiedPush endpoint (RFC 8030) through the SSRF-guarded
/// federation client. Returns whether the endpoint is gone.
async fn send_unifiedpush(
    state: &AppState,
    device: &DeviceRow,
    body: Vec<u8>,
    urgency: PushUrgency,
    ttl: u32,
) -> bool {
    let mut headers = HeaderMap::new();
    let urgency = match urgency {
        PushUrgency::High => "high",
        PushUrgency::Normal => "normal",
    };
    for (name, value) in [
        ("ttl", ttl.to_string()),
        ("urgency", urgency.to_owned()),
        ("content-encoding", "aes128gcm".to_owned()),
        ("content-type", "application/octet-stream".to_owned()),
    ] {
        if let Ok(value) = HeaderValue::from_str(&value) {
            headers.insert(HeaderName::from_static(name), value);
        }
    }
    match crate::federation::http::send(
        state.config.federation.insecure_http,
        reqwest::Method::POST,
        &device.endpoint,
        headers,
        Some(body),
    )
    .await
    {
        Ok((status, _)) if status == StatusCode::NOT_FOUND || status == StatusCode::GONE => true,
        Ok((status, _)) if status.is_success() => false,
        Ok((status, _)) => {
            tracing::debug!(%status, device = device.id, "UnifiedPush endpoint rejected a push");
            false
        }
        Err(e) => {
            tracing::debug!(error = %e, device = device.id, "UnifiedPush endpoint unreachable");
            false
        }
    }
}
