//! Federation between Rookla servers (milestone M2).
//!
//! Model: every guild and DM lives on exactly one server. Users act on other
//! servers with that server's own tokens, obtained by presenting a
//! federation token issued by their home server (`/federation/session`).
//! Servers talk to each other only through signed S2S requests.

pub mod cleanup;
mod discovery;
pub(crate) mod http;
pub mod outbox;
mod policy;
pub mod s2s;
pub mod tokens;

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use rookla_proto::api::{limits, TokenResponse};
use rookla_proto::federation::{
    AccountDeleted, DmBlockNotification, DmNotification, DmNotificationResponse, Empty,
    FederationSessionRequest, FederationTokenRequest, FederationTokenResponse, ProfileUpdate,
    RemoteDm,
};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::user_id::validate_server_name;
use rookla_proto::{Snowflake, UserId};
use sqlx::{PgConnection, PgExecutor};
use time::OffsetDateTime;

pub use self::discovery::DiscoveryCache;
pub use self::policy::{FederationConfig, FederationMode};
use crate::api::auth::issue_tokens;
use crate::auth::AuthUser;
use crate::error::{validate_text, ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, sf, AppState, UserRow};

/// Runtime federation state shared by all requests.
#[derive(Default)]
pub struct Federation {
    pub discovery: DiscoveryCache,
    /// Profile updates from other servers are applied one at a time, so
    /// their revisions can be compared.
    profiles: tokio::sync::Mutex<()>,
}

impl Federation {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Federation routes, merged into the `/api/v0` router.
pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/federation/token", post(issue_token))
        .route("/federation/session", post(open_session))
        .route("/s2s/dm", post(receive_dm_notification))
        .route("/s2s/dm/block", post(receive_dm_block))
        .route("/s2s/profile", post(receive_profile))
        .route("/s2s/account-deleted", post(receive_account_deleted))
        .route("/users/@me/remote-dms", get(my_remote_dms))
        .route("/users/@me/federated-servers", get(my_servers))
        .route(
            "/users/@me/federated-servers/{server}",
            axum::routing::delete(forget_server),
        )
}

/// Records a one-time identifier. Returns false if it was already used.
/// Expired ones are removed by [`delete_expired_nonces`] in the background.
pub async fn consume_nonce(
    db: impl PgExecutor<'_>,
    nonce: &str,
    expires_at: OffsetDateTime,
) -> ApiResult<bool> {
    let inserted = sqlx::query(
        "INSERT INTO federation_nonces (nonce, expires_at) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(nonce)
    .bind(expires_at)
    .execute(db)
    .await?;
    Ok(inserted.rows_affected() == 1)
}

/// Removes one-time identifiers whose request or token has expired.
pub async fn delete_expired_nonces(db: impl PgExecutor<'_>) -> ApiResult<u64> {
    let deleted = sqlx::query("DELETE FROM federation_nonces WHERE expires_at < now()")
        .execute(db)
        .await?;
    Ok(deleted.rows_affected())
}

/// The image hashes a home server announces for its user.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Look {
    pub avatar: Option<String>,
    pub frame: Option<String>,
    pub nameplate: Option<String>,
}

impl Look {
    /// Drops everything that isn't a hash.
    pub fn sanitized(self) -> Self {
        let hash = |h: Option<String>| h.filter(|h| crate::api::avatars::valid_hash(h));
        Self {
            avatar: hash(self.avatar),
            frame: hash(self.frame),
            nameplate: hash(self.nameplate),
        }
    }
}

/// Creates or updates the local record of a user from another server.
/// `look`: `Some` replaces the stored image hashes (from a federation
/// token or profile update), `None` keeps them.
pub async fn upsert_remote_user(
    state: &AppState,
    handle: &UserId,
    display_name: &str,
    look: Option<Look>,
) -> ApiResult<Snowflake> {
    let display_name = validate_text(display_name, limits::DISPLAY_NAME_MAX, "display_name")
        .unwrap_or_else(|_| handle.localpart().to_owned());
    let look = look.map(Look::sanitized);
    let before: Option<UserRow> = sqlx::query_as(
        "SELECT id, username, home_server, display_name, avatar_hash, frame_hash, nameplate_hash
         FROM users WHERE username = $1 AND home_server = $2",
    )
    .bind(handle.localpart())
    .bind(handle.server_name())
    .fetch_optional(&state.db)
    .await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO users (id, username, home_server, display_name, avatar_hash,
                            frame_hash, nameplate_hash)
         VALUES ($1, $2, $3, $4, $5, $7, $8)
         ON CONFLICT ON CONSTRAINT users_handle_unique
         DO UPDATE SET pruned_at = NULL,
                       display_name = CASE WHEN users.deleted_at IS NULL
                                           THEN EXCLUDED.display_name
                                           ELSE users.display_name END,
                       avatar_hash = CASE WHEN $6 AND users.deleted_at IS NULL
                                          THEN EXCLUDED.avatar_hash
                                          ELSE users.avatar_hash END,
                       frame_hash = CASE WHEN $6 AND users.deleted_at IS NULL
                                         THEN EXCLUDED.frame_hash
                                         ELSE users.frame_hash END,
                       nameplate_hash = CASE WHEN $6 AND users.deleted_at IS NULL
                                             THEN EXCLUDED.nameplate_hash
                                             ELSE users.nameplate_hash END
         RETURNING id",
    )
    .bind(db_id(state.ids.next()))
    .bind(handle.localpart())
    .bind(handle.server_name())
    .bind(&display_name)
    .bind(look.as_ref().and_then(|l| l.avatar.as_deref()))
    .bind(look.is_some())
    .bind(look.as_ref().and_then(|l| l.frame.as_deref()))
    .bind(look.as_ref().and_then(|l| l.nameplate.as_deref()))
    .fetch_one(&state.db)
    .await?;
    if let Some(before) = before {
        let old = Look {
            avatar: before.avatar_hash,
            frame: before.frame_hash,
            nameplate: before.nameplate_hash,
        };
        if before.display_name != display_name || look.is_some_and(|l| l != old) {
            remote_profile_changed(state, handle, sf(id), &display_name).await?;
        }
    }
    Ok(sf(id))
}

/// A remote user's profile changed: tells everyone here who sees them.
async fn remote_profile_changed(
    state: &AppState,
    handle: &UserId,
    id: Snowflake,
    display_name: &str,
) -> ApiResult<()> {
    // Local users with a DM hosted elsewhere show the name from remote_dms.
    let dm_users: Vec<i64> = sqlx::query_scalar(
        "UPDATE remote_dms SET with_display_name = $2 WHERE with_handle = $1 RETURNING user_id",
    )
    .bind(handle.to_string())
    .bind(display_name)
    .fetch_all(&state.db)
    .await?;
    crate::api::users::publish_user_update(state, id).await?;
    if !dm_users.is_empty() {
        let user = crate::api::load_user(state, id).await?;
        for u in dm_users {
            state
                .bus
                .publish(Topic::User(sf(u)), ServerEvent::UserUpdate(user.clone()));
        }
    }
    Ok(())
}

/// Remembers that `server` knows local user `user_id`, so profile changes
/// get forwarded there.
pub async fn remember_peer(state: &AppState, user_id: Snowflake, server: &str) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO federation_peers (user_id, server) VALUES ($1, $2)
         ON CONFLICT (user_id, server) DO UPDATE SET last_seen = now()",
    )
    .bind(db_id(user_id))
    .bind(server)
    .execute(&state.db)
    .await?;
    Ok(())
}

/// Queues a local user's current profile for every server that knows
/// them, in the transaction that changed it (so the change can't commit
/// without its notifications). Send the returned rows with
/// [`outbox::send_all`] after the commit.
pub async fn queue_profile(
    conn: &mut PgConnection,
    state: &AppState,
    user_id: Snowflake,
) -> ApiResult<Vec<i64>> {
    let servers = peer_servers(conn, state, user_id).await?;
    if servers.is_empty() {
        return Ok(Vec::new());
    }
    let row = local_user_row(conn, user_id).await?;
    let user = state.user_from_row(row);
    let body = serde_json::to_string(&ProfileUpdate {
        user: user.handle.clone(),
        display_name: user.display_name,
        avatar: user.avatar,
        frame: user.frame,
        nameplate: user.nameplate,
        revision: Some(state.ids.next()),
    })
    .map_err(anyhow::Error::from)?;
    let dedupe = format!("profile:{}", user.handle);
    let mut ids = Vec::with_capacity(servers.len());
    for server in servers {
        ids.push(
            outbox::enqueue(conn, state, &server, "/s2s/profile", &dedupe, body.clone()).await?,
        );
    }
    Ok(ids)
}

/// The servers that know local user `user_id` and that we federate with.
async fn peer_servers(
    conn: &mut PgConnection,
    state: &AppState,
    user_id: Snowflake,
) -> ApiResult<Vec<String>> {
    let servers: Vec<String> =
        sqlx::query_scalar("SELECT server FROM federation_peers WHERE user_id = $1")
            .bind(db_id(user_id))
            .fetch_all(conn)
            .await?;
    Ok(servers
        .into_iter()
        .filter(|server| state.config.federation.check(server).is_ok())
        .collect())
}

/// `POST /s2s/profile` (signed): a user of the origin server changed their
/// profile. Only updates users this server already knows.
async fn receive_profile(
    State(state): State<Arc<AppState>>,
    crate::auth::ClientIp(ip): crate::auth::ClientIp,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Empty>> {
    state.rate_limit(&format!("s2s-ip:{ip}"), state.config.limits.federation)?;
    let origin = s2s::verify(&state, &method, uri.path(), &headers, &body).await?;
    state.rate_limit(&format!("s2s:{origin}"), state.config.limits.federation)?;
    let update: ProfileUpdate = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("invalid_body", "invalid profile update"))?;
    if update.user.server_name() != origin {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "invalid_sender",
            "user does not belong to the origin server",
        ));
    }
    let known: Option<i64> =
        // Pruned users get their profile back when they return here.
        sqlx::query_scalar(
            "SELECT id FROM users WHERE username = $1 AND home_server = $2 AND pruned_at IS NULL",
        )
        .bind(update.user.localpart())
        .bind(&origin)
            .fetch_optional(&state.db)
            .await?;
    let _turn = state.federation.profiles.lock().await;
    let revision = update.revision.map(db_id);
    let Some(id) = known else {
        return rename_in_remote_dms(&state, &origin, &update).await;
    };
    let newest = sqlx::query(
        "UPDATE users SET profile_revision = COALESCE($2, profile_revision)
         WHERE id = $1 AND ($2 IS NULL OR profile_revision IS NULL OR profile_revision < $2)",
    )
    .bind(id)
    .bind(revision)
    .execute(&state.db)
    .await?
    .rows_affected()
        == 1;
    if newest {
        upsert_remote_user(
            &state,
            &update.user,
            &update.display_name,
            Some(Look {
                avatar: update.avatar,
                frame: update.frame,
                nameplate: update.nameplate,
            }),
        )
        .await?;
    }
    Ok(Json(Empty {}))
}

/// A new name of someone who has no record here, only DMs with local users
/// on their own server.
async fn rename_in_remote_dms(
    state: &AppState,
    origin: &str,
    update: &ProfileUpdate,
) -> ApiResult<Json<Empty>> {
    let name = validate_text(
        &update.display_name,
        limits::DISPLAY_NAME_MAX,
        "display_name",
    )
    .unwrap_or_else(|_| update.user.localpart().to_owned());
    let renamed: Vec<(i64, i64)> = sqlx::query_as(
        "UPDATE remote_dms SET with_display_name = $3,
                name_revision = COALESCE($4, name_revision)
         WHERE server = $1 AND with_handle = $2 AND with_display_name <> $3
           AND ($4::BIGINT IS NULL OR name_revision IS NULL OR name_revision < $4)
         RETURNING user_id, channel_id",
    )
    .bind(origin)
    .bind(update.user.to_string())
    .bind(&name)
    .bind(update.revision.map(db_id))
    .fetch_all(&state.db)
    .await?;
    for (user, channel) in renamed {
        state.bus.publish(
            Topic::User(sf(user)),
            ServerEvent::RemoteDmCreate(RemoteDm {
                server: origin.to_owned(),
                channel_id: sf(channel),
                with: update.user.clone(),
                with_display_name: name.clone(),
            }),
        );
    }
    Ok(Json(Empty {}))
}

/// Queues the news that a local account was deleted for every server that
/// knows the user, in the erasing transaction. Send the returned rows with
/// [`outbox::send_all`] after the commit.
pub async fn queue_account_deleted(
    conn: &mut PgConnection,
    state: &AppState,
    user_id: Snowflake,
    delete_messages: bool,
) -> ApiResult<Vec<i64>> {
    let servers = peer_servers(conn, state, user_id).await?;
    if servers.is_empty() {
        return Ok(Vec::new());
    }
    let row = local_user_row(conn, user_id).await?;
    let handle = state.user_from_row(row).handle;
    let body = serde_json::to_string(&AccountDeleted {
        user: handle.clone(),
        delete_messages,
    })
    .map_err(anyhow::Error::from)?;
    let dedupe = format!("deleted:{handle}");
    let mut ids = Vec::with_capacity(servers.len());
    for server in servers {
        ids.push(
            outbox::enqueue(
                conn,
                state,
                &server,
                "/s2s/account-deleted",
                &dedupe,
                body.clone(),
            )
            .await?,
        );
    }
    Ok(ids)
}

/// Kept a little longer than any token issued before the deletion is valid.
const DELETED_MARK_EXTRA: std::time::Duration = std::time::Duration::from_secs(3600);

/// Marks a deleted user of another server among the one-time identifiers.
fn deleted_mark(user: &UserId) -> String {
    format!("deleted:{user}")
}

async fn deleted_at_home(state: &AppState, user: &UserId) -> ApiResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM federation_nonces WHERE nonce = $1 AND expires_at > now())",
    )
    .bind(deleted_mark(user))
    .fetch_one(&state.db)
    .await?)
}

/// `POST /s2s/account-deleted` (signed): a user of the origin server
/// deleted their account. Their copy here is erased like a local account;
/// guilds they own here go to the member with the highest role (or are
/// deleted when nobody else is left).
async fn receive_account_deleted(
    State(state): State<Arc<AppState>>,
    crate::auth::ClientIp(ip): crate::auth::ClientIp,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Empty>> {
    state.rate_limit(&format!("s2s-ip:{ip}"), state.config.limits.federation)?;
    let origin = s2s::verify(&state, &method, uri.path(), &headers, &body).await?;
    state.rate_limit(&format!("s2s:{origin}"), state.config.limits.federation)?;
    let notice: AccountDeleted = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("invalid_body", "invalid account deletion"))?;
    if notice.user.server_name() != origin {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "invalid_sender",
            "user does not belong to the origin server",
        ));
    }
    // Before looking for a record: a token issued before the deletion could
    // still create one (see `open_session`).
    sqlx::query(
        "INSERT INTO federation_nonces (nonce, expires_at) VALUES ($1, $2)
         ON CONFLICT (nonce) DO UPDATE SET expires_at = EXCLUDED.expires_at",
    )
    .bind(deleted_mark(&notice.user))
    .bind(OffsetDateTime::now_utc() + 2 * tokens::TOKEN_TTL + DELETED_MARK_EXTRA)
    .execute(&state.db)
    .await?;
    let known: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM users WHERE username = $1 AND home_server = $2 AND deleted_at IS NULL",
    )
    .bind(notice.user.localpart())
    .bind(&origin)
    .fetch_optional(&state.db)
    .await?;
    let Some(id) = known else {
        return Ok(Json(Empty {}));
    };
    let user = sf(id);
    // Not stopped halfway by the request's timeout.
    tokio::spawn(async move {
        hand_over_guilds(&state, user).await?;
        crate::api::data::erase(&state, user, notice.delete_messages, false).await?;
        // The account is gone, whatever happens now.
        if let Err(e) = crate::api::users::publish_user_update(&state, user).await {
            tracing::warn!(user = %notice.user, error = %e.message, "announcing a deleted account failed");
        }
        tracing::info!(user = %notice.user, "remote account deleted by its home server");
        ApiResult::Ok(())
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(Json(Empty {}))
}

/// How often a guild's successor is looked for again when they just left.
const HAND_OVER_ATTEMPTS: usize = 5;

/// Gives each guild `owner` owns to the remaining member with the highest
/// role (earliest joined on ties), or deletes it if nobody else is left.
async fn hand_over_guilds(state: &Arc<AppState>, owner: Snowflake) -> ApiResult<()> {
    let guilds: Vec<i64> = sqlx::query_scalar("SELECT id FROM guilds WHERE owner_id = $1")
        .bind(db_id(owner))
        .fetch_all(&state.db)
        .await?;
    // Members come and go meanwhile: then the same guild is tried again.
    for guild in guilds {
        for attempt in 1.. {
            match hand_over(state, owner, guild).await {
                Ok(true) => break,
                Ok(false) if attempt < HAND_OVER_ATTEMPTS => {}
                Ok(false) => {
                    return Err(ApiError::conflict(
                        "owns_guilds",
                        "the guild's members are changing; try again",
                    ))
                }
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

/// Hands one guild over; false if its members changed meanwhile.
async fn hand_over(state: &Arc<AppState>, owner: Snowflake, guild: i64) -> ApiResult<bool> {
    let successor: Option<i64> = sqlx::query_scalar(
        "SELECT m.user_id FROM members m JOIN users u ON u.id = m.user_id
             LEFT JOIN member_roles mr ON mr.guild_id = m.guild_id AND mr.user_id = m.user_id
             LEFT JOIN roles r ON r.id = mr.role_id
             WHERE m.guild_id = $1 AND m.user_id <> $2
               AND u.suspended_at IS NULL AND u.deleted_at IS NULL
             GROUP BY m.user_id, m.joined_at
             ORDER BY max(r.position) DESC NULLS LAST, m.joined_at, m.user_id
             LIMIT 1",
    )
    .bind(guild)
    .bind(db_id(owner))
    .fetch_optional(&state.db)
    .await?;
    let guild_id = sf(guild);
    match successor {
        Some(new_owner) => {
            match crate::api::guilds::set_owner(state, guild_id, owner, sf(new_owner)).await {
                Ok(_) => {}
                Err(e) if e.status == StatusCode::NOT_FOUND => {
                    // The guild is gone, or the successor left.
                    return Ok(!owns(state, owner, guild).await?);
                }
                // Not the owner any more.
                Err(e) if e.status == StatusCode::FORBIDDEN => {}
                Err(e) => return Err(e),
            }
        }
        None => {
            if !crate::api::guilds::remove_abandoned(state, guild_id, owner).await? {
                return Ok(!owns(state, owner, guild).await?);
            }
            state.bus.publish(
                crate::events::Topic::Guild(guild_id),
                rookla_proto::gateway::ServerEvent::GuildDelete { id: guild_id },
            );
        }
    }
    Ok(true)
}

async fn owns(state: &AppState, owner: Snowflake, guild: i64) -> ApiResult<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM guilds WHERE id = $1 AND owner_id = $2)")
            .bind(guild)
            .bind(db_id(owner))
            .fetch_one(&state.db)
            .await?,
    )
}

async fn local_user_row(conn: &mut PgConnection, user_id: Snowflake) -> ApiResult<UserRow> {
    let row: UserRow = sqlx::query_as(
        "SELECT id, username, home_server, display_name, avatar_hash, frame_hash, nameplate_hash
         FROM users WHERE id = $1",
    )
    .bind(db_id(user_id))
    .fetch_one(conn)
    .await?;
    if row.home_server.is_some() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "remote_user",
            "only users of this server can do this here",
        ));
    }
    Ok(row)
}

/// Most other servers a user can connect to.
const PEERS_MAX: i64 = 200;

/// Remembers a server the user connects to themselves, once it answered: a
/// name nobody answers to would only collect notifications.
async fn remember_own_peer(state: &AppState, me: Snowflake, server: &str) -> ApiResult<()> {
    let known: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM federation_peers WHERE user_id = $1 AND server = $2)",
    )
    .bind(db_id(me))
    .bind(server)
    .fetch_one(&state.db)
    .await?;
    if !known {
        // Servers that only host DMs others started don't count.
        let peers: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM federation_peers p WHERE p.user_id = $1
               AND NOT EXISTS (SELECT 1 FROM remote_dms d
                               WHERE d.user_id = p.user_id AND d.server = p.server)",
        )
        .bind(db_id(me))
        .fetch_one(&state.db)
        .await?;
        if peers >= PEERS_MAX {
            return Err(ApiError::bad_request(
                "too_many_servers",
                format!("you can connect to at most {PEERS_MAX} other servers"),
            ));
        }
        let answered = state
            .federation
            .discovery
            .get(&state.config.federation, server)
            .await;
        if let Err(err) = answered {
            tracing::debug!(
                server,
                code = err.code,
                "not remembering an unreachable server"
            );
            return Ok(());
        }
    }
    remember_peer(state, me, server).await?;
    sqlx::query("UPDATE federation_peers SET reconnect = true WHERE user_id = $1 AND server = $2")
        .bind(db_id(me))
        .bind(server)
        .execute(&state.db)
        .await?;
    Ok(())
}

/// `POST /federation/token`: a local user asks for a token to present to
/// another server.
async fn issue_token(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<FederationTokenRequest>,
) -> ApiResult<Json<FederationTokenResponse>> {
    state.rate_limit(&format!("fedtoken:{me}"), state.config.limits.federation)?;
    let row = local_user_row(&mut *state.db.acquire().await?, me).await?;
    let audience = req.audience.trim().to_ascii_lowercase();
    validate_server_name(&audience)
        .map_err(|_| ApiError::bad_request("invalid_audience", "invalid server name"))?;
    if audience == state.config.server_name {
        return Err(ApiError::bad_request(
            "invalid_audience",
            "use the normal login for this server",
        ));
    }
    state.config.federation.check(&audience)?;
    remember_own_peer(&state, me, &audience).await?;
    let handle = state.user_from_row(row.clone()).handle;
    let token = tokens::issue(
        &state,
        &handle,
        &row.display_name,
        &Look {
            avatar: row.avatar_hash,
            frame: row.frame_hash,
            nameplate: row.nameplate_hash,
        },
        &audience,
    )?;
    Ok(Json(FederationTokenResponse {
        token,
        audience,
        expires_in: tokens::TOKEN_TTL.as_secs(),
    }))
}

/// `POST /federation/session`: a user of another server exchanges a
/// federation token for this server's normal access and refresh tokens.
async fn open_session(
    State(state): State<Arc<AppState>>,
    crate::auth::ClientIp(ip): crate::auth::ClientIp,
    Json(req): Json<FederationSessionRequest>,
) -> ApiResult<Json<TokenResponse>> {
    // Verification may fetch the issuer's discovery document: limit first.
    state.rate_limit(&format!("fedsession:{ip}"), state.config.limits.federation)?;
    let verified = tokens::verify(&state, &req.token).await?;
    let nonce = format!("tok:{}:{}", verified.issuer, verified.jti);
    if !consume_nonce(&state.db, &nonce, verified.expires_at).await? {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "invalid_federation_token",
            "token was already used",
        ));
    }
    if deleted_at_home(&state, &verified.handle).await? {
        return Err(crate::api::auth::account_suspended());
    }
    let user_id = upsert_remote_user(
        &state,
        &verified.handle,
        &verified.display_name,
        Some(verified.look),
    )
    .await?;
    // After the record exists: a deletion arriving now finds it.
    if deleted_at_home(&state, &verified.handle).await? {
        return Err(crate::api::auth::account_suspended());
    }
    // Operators can suspend remote users on this server too.
    if state.guard.is_suspended(user_id) {
        return Err(crate::api::auth::account_suspended());
    }
    let mut tx = state.db.begin().await?;
    let tokens = issue_tokens(&state, &mut tx, user_id, state.ids.next()).await?;
    tx.commit().await?;
    tracing::info!(handle = %verified.handle, "federated session opened");
    Ok(Json(tokens))
}

/// Ends the sessions of users whose home server isn't allowed (anymore).
/// Runs on start, before [`crate::load_guard`]: the federation settings only
/// change with a restart. Returns how many sessions ended.
pub async fn end_denied_sessions(state: &AppState) -> ApiResult<usize> {
    let mut tx = state.db.begin().await?;
    let servers: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT u.home_server FROM users u JOIN refresh_tokens t ON t.user_id = u.id
         WHERE u.home_server IS NOT NULL",
    )
    .fetch_all(&mut *tx)
    .await?;
    let denied: Vec<String> = servers
        .into_iter()
        .filter(|server| !state.config.federation.allows(server))
        .collect();
    if denied.is_empty() {
        return Ok(0);
    }
    let mut sessions: Vec<i64> = sqlx::query_scalar(
        "DELETE FROM refresh_tokens t USING users u
         WHERE u.id = t.user_id AND u.home_server = ANY($1) RETURNING t.family_id",
    )
    .bind(&denied)
    .fetch_all(&mut *tx)
    .await?;
    sessions.sort_unstable();
    sessions.dedup();
    crate::guard::persist_revoked(&mut tx, &sessions).await?;
    tx.commit().await?;
    Ok(sessions.len())
}

/// DMs of one user that one other server may host.
const REMOTE_DMS_PER_SERVER: i64 = 1000;

/// `POST /s2s/dm` (signed): another server hosts a new DM with one of our
/// users. Records the link and tells the user's clients.
async fn receive_dm_notification(
    State(state): State<Arc<AppState>>,
    crate::auth::ClientIp(ip): crate::auth::ClientIp,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<DmNotificationResponse>> {
    // Per IP before verification (which can trigger discovery fetches), per
    // verified origin server afterwards.
    state.rate_limit(&format!("s2s-ip:{ip}"), state.config.limits.federation)?;
    let origin = s2s::verify(&state, &method, uri.path(), &headers, &body).await?;
    state.rate_limit(&format!("s2s:{origin}"), state.config.limits.federation)?;
    let note: DmNotification = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("invalid_body", "invalid notification"))?;
    if note.from.server_name() != origin {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "invalid_sender",
            "sender does not belong to the origin server",
        ));
    }
    if note.to.server_name() != state.config.server_name {
        return Err(ApiError::not_found("user"));
    }
    let recipient: UserRow = sqlx::query_as(
        "SELECT id, username, home_server, display_name FROM users
         WHERE username = $1 AND home_server IS NULL AND deleted_at IS NULL",
    )
    .bind(note.to.localpart())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("user"))?;
    let sender_id: Option<i64> =
        sqlx::query_scalar("SELECT id FROM users WHERE username = $1 AND home_server = $2")
            .bind(note.from.localpart())
            .bind(&origin)
            .fetch_optional(&state.db)
            .await?;
    let with_display_name = validate_text(
        &note.from_display_name,
        limits::DISPLAY_NAME_MAX,
        "display_name",
    )
    .unwrap_or_else(|_| note.from.localpart().to_owned());
    let mut tx = state.db.begin().await?;
    // Also keeps a block set right now from missing the new DM.
    crate::api::privacy::lock_links(&mut tx, sf(recipient.id)).await?;
    crate::api::privacy::check_new_dm(
        &mut tx,
        sender_id.map(sf),
        &note.from,
        sf(recipient.id),
        note.shares_guild,
    )
    .await?;
    // A server hosts one DM per pair of users: a new one replaces the old.
    sqlx::query(
        "DELETE FROM remote_dms
         WHERE user_id = $1 AND server = $2 AND with_handle = $3 AND channel_id <> $4",
    )
    .bind(recipient.id)
    .bind(&origin)
    .bind(note.from.to_string())
    .bind(db_id(note.channel_id))
    .execute(&mut *tx)
    .await?;
    let known: i64 =
        sqlx::query_scalar("SELECT count(*) FROM remote_dms WHERE user_id = $1 AND server = $2")
            .bind(recipient.id)
            .bind(&origin)
            .fetch_one(&mut *tx)
            .await?;
    if known >= REMOTE_DMS_PER_SERVER {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "dm_not_allowed",
            "this user has too many DMs hosted on your server",
        ));
    }
    sqlx::query(
        "INSERT INTO remote_dms (user_id, server, channel_id, with_handle, with_display_name)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (user_id, server, channel_id)
         DO UPDATE SET with_display_name = EXCLUDED.with_display_name",
    )
    .bind(recipient.id)
    .bind(&origin)
    .bind(db_id(note.channel_id))
    .bind(note.from.to_string())
    .bind(&with_display_name)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    remember_peer(&state, sf(recipient.id), &origin).await?;

    state.bus.publish(
        Topic::User(sf(recipient.id)),
        ServerEvent::RemoteDmCreate(RemoteDm {
            server: origin,
            channel_id: note.channel_id,
            with: note.from,
            with_display_name,
        }),
    );
    Ok(Json(DmNotificationResponse {
        display_name: recipient.display_name,
    }))
}

/// `POST /s2s/dm/block` (signed): a user of the origin server blocked or
/// unblocked the other participant of a DM hosted here.
async fn receive_dm_block(
    State(state): State<Arc<AppState>>,
    crate::auth::ClientIp(ip): crate::auth::ClientIp,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Empty>> {
    state.rate_limit(&format!("s2s-ip:{ip}"), state.config.limits.federation)?;
    let origin = s2s::verify(&state, &method, uri.path(), &headers, &body).await?;
    state.rate_limit(&format!("s2s:{origin}"), state.config.limits.federation)?;
    let note: DmBlockNotification = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("invalid_body", "invalid notification"))?;
    if note.user.server_name() != origin {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "invalid_sender",
            "user does not belong to the origin server",
        ));
    }
    let updated = sqlx::query(
        "UPDATE dm_participants p SET blocked = $3,
                blocked_revision = COALESCE($6, p.blocked_revision)
         FROM users u, channels c
         WHERE p.channel_id = $1 AND p.user_id = u.id AND c.id = p.channel_id
           AND c.kind = $4 AND u.username = $2 AND u.home_server = $5
           AND ($6::BIGINT IS NULL OR p.blocked_revision IS NULL OR p.blocked_revision < $6)",
    )
    .bind(db_id(note.channel_id))
    .bind(note.user.localpart())
    .bind(note.blocked)
    .bind(crate::api::KIND_DM)
    .bind(&origin)
    .bind(note.revision.map(db_id))
    .execute(&state.db)
    .await?;
    if updated.rows_affected() == 0 {
        let outdated: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dm_participants p JOIN users u ON u.id = p.user_id
                            JOIN channels c ON c.id = p.channel_id
                            WHERE p.channel_id = $1 AND c.kind = $2
                              AND u.username = $3 AND u.home_server = $4)",
        )
        .bind(db_id(note.channel_id))
        .bind(crate::api::KIND_DM)
        .bind(note.user.localpart())
        .bind(&origin)
        .fetch_one(&state.db)
        .await?;
        return if outdated {
            // Something newer has been applied already.
            Ok(Json(Empty {}))
        } else {
            Err(ApiError::not_found("channel"))
        };
    }
    if note.blocked {
        crate::voice::end_dm_call(&state, note.channel_id).await;
    }
    Ok(Json(Empty {}))
}

/// DMs of `user_id` that are hosted on other servers.
pub async fn list_remote_dms(state: &AppState, user_id: Snowflake) -> ApiResult<Vec<RemoteDm>> {
    let rows: Vec<(String, i64, String, String)> = sqlx::query_as(
        "SELECT server, channel_id, with_handle, with_display_name FROM remote_dms
         WHERE user_id = $1 ORDER BY created_at DESC",
    )
    .bind(db_id(user_id))
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(server, channel_id, with, with_display_name)| {
            Some(RemoteDm {
                server,
                channel_id: sf(channel_id),
                with: with.parse().ok()?,
                with_display_name,
            })
        })
        .collect())
}

/// `GET /users/@me/federated-servers`: other servers the user opened
/// sessions on (for reconnecting after a fresh login).
async fn my_servers(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<Vec<String>>> {
    let servers = sqlx::query_scalar(
        "SELECT server FROM federation_peers
         WHERE user_id = $1 AND reconnect AND last_seen > now() - interval '180 days'
         ORDER BY server",
    )
    .bind(db_id(me))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(servers))
}

/// `DELETE /users/@me/federated-servers/{server}`: no need to reconnect
/// there (profile changes are still forwarded).
async fn forget_server(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    axum::extract::Path(server): axum::extract::Path<String>,
) -> ApiResult<Json<Empty>> {
    sqlx::query("UPDATE federation_peers SET reconnect = false WHERE user_id = $1 AND server = $2")
        .bind(db_id(me))
        .bind(server.to_ascii_lowercase())
        .execute(&state.db)
        .await?;
    Ok(Json(Empty {}))
}

async fn my_remote_dms(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<Vec<RemoteDm>>> {
    Ok(Json(list_remote_dms(&state, me).await?))
}

/// Opens (or returns the existing) DM from local user `me` to a user on
/// another server, hosted here.
///
/// The channel exists here, hidden from `me`, before the recipient's server
/// is told about it, so the link stored there never points to nothing. If
/// the answer gets lost, opening the DM again announces the same channel.
/// Callers serialize requests for the same pair within the process; no
/// database connection is held while waiting for the other server.
pub async fn open_remote_dm(
    state: &AppState,
    me: Snowflake,
    recipient: &UserId,
    encrypted: bool,
) -> ApiResult<Snowflake> {
    use crate::api::users::{insert_dm, NewDm};

    let server = recipient.server_name();
    state.config.federation.check(server)?;
    let me_row = local_user_row(&mut *state.db.acquire().await?, me).await?;

    let known: Option<(i64, Option<i64>, Option<bool>)> = sqlx::query_as(
        "SELECT u.id, p.channel_id, p.announced FROM users u
         LEFT JOIN dm_pairs p ON p.user_a = LEAST(u.id, $3) AND p.user_b = GREATEST(u.id, $3)
         WHERE u.username = $1 AND u.home_server = $2",
    )
    .bind(recipient.localpart())
    .bind(server)
    .bind(db_id(me))
    .fetch_optional(&state.db)
    .await?;
    if let Some((_, Some(channel), Some(true))) = known {
        return Ok(sf(channel));
    }
    // The other side already hosts a DM with us: use that one.
    let hosted_there: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM remote_dms
                        WHERE user_id = $1 AND server = $2 AND with_handle = $3)",
    )
    .bind(db_id(me))
    .bind(server)
    .bind(recipient.to_string())
    .fetch_one(&state.db)
    .await?;
    if hosted_there {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "dm_hosted_elsewhere",
            "a DM with this user already exists on their server",
        ));
    }
    let shares_guild = match known {
        Some((other, ..)) => crate::api::privacy::shares_guild(&state.db, me, sf(other)).await?,
        None => false,
    };
    // Unreachable servers fail here, before anything is stored.
    state
        .federation
        .discovery
        .get(&state.config.federation, server)
        .await?;

    let (channel_id, created) = match known {
        Some((_, Some(channel), _)) => (sf(channel), false),
        _ => {
            let other = match known {
                Some((other, ..)) => sf(other),
                // The name comes with the answer.
                None => upsert_remote_user(state, recipient, recipient.localpart(), None).await?,
            };
            let NewDm {
                channel_id,
                created,
            } = insert_dm(state, me, other, encrypted, false).await?;
            (channel_id, created)
        }
    };
    let my_handle = state.user_from_row(me_row.clone()).handle;
    let answer: ApiResult<DmNotificationResponse> = s2s::post(
        state,
        server,
        "/s2s/dm",
        &DmNotification {
            channel_id,
            from: my_handle,
            from_display_name: me_row.display_name,
            to: recipient.clone(),
            shares_guild,
        },
    )
    .await;
    let answer = match answer {
        Ok(answer) => answer,
        Err(e) => {
            // Clearly refused: the other server has no link. (After an
            // earlier attempt without an answer it may have one.)
            if created && (e.status == StatusCode::NOT_FOUND || e.code == "dm_not_allowed") {
                sqlx::query(
                    "DELETE FROM channels c USING dm_pairs p
                     WHERE c.id = $1 AND p.channel_id = c.id AND NOT p.announced",
                )
                .bind(db_id(channel_id))
                .execute(&state.db)
                .await?;
            }
            return Err(e);
        }
    };
    remember_peer(state, me, server).await?;
    upsert_remote_user(state, recipient, &answer.display_name, None).await?;
    sqlx::query("UPDATE dm_pairs SET announced = true WHERE channel_id = $1")
        .bind(db_id(channel_id))
        .execute(&state.db)
        .await?;
    crate::api::users::publish_new_dm(state, channel_id).await?;
    Ok(channel_id)
}
