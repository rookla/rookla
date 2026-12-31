//! Decorations: avatar frames, nameplates and profile banners.
//!
//! Local users upload images, wear them, and may submit them for the
//! server's gallery, where every local user can put them on. Submissions
//! are checked by the operators and the reviewers they appoint, who can
//! also remove an image from everyone wearing it.
//!
//! Users wear image *hashes* (like avatars), so a decoration whose creator
//! withdraws or deletes it stays with the people who already wear it. A
//! file lives under `decorations/<hash>` as long as a decoration or a
//! local user refers to it; every change of those references that could
//! add one holds the hash's advisory lock ([`lock_hash`]).
//!
//! Other servers learn what a user wears with the profile and fetch the
//! public image; clients load it through their own home server.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use rookla_proto::api::{
    limits, Decoration, DecorationKind, DecorationReviewQueue, DecorationStatus, MyDecorations,
    ReportDecorationRequest, ReportedDecoration, ReviewDecorationRequest, User, UserProfile,
    WearDecorationsRequest,
};
use rookla_proto::moderation::limits::REASON_MAX;
use rookla_proto::Snowflake;
use serde::{Deserialize, Serialize};
use sqlx::{AssertSqlSafe, PgConnection};

use super::account::require_local;
use super::admin::{is_admin, require_admin};
use super::attachments::UploadSlot;
use super::avatars::{cached_image, genuine, prepare_image, unreadable, valid_hash};
use super::image_cache;
use super::reviews;
use super::{load_user, USER_COLUMNS};
use crate::audit::{operator, record_operator_in};
use crate::auth::AuthUser;
use crate::error::{validate_text, ApiError, ApiResult};
use crate::state::{db_id, sf, AppState, UserRow};
use crate::storage::StorageError;

const CACHE_CONTROL: &str = "public, max-age=31536000, immutable";

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/users/@me/decorations", get(mine).put(wear))
        .route("/decorations", get(gallery).post(upload))
        .route("/decorations/review", get(review_queue))
        .route("/decorations/reviewers", get(reviewers))
        .route(
            "/decorations/reviewers/{username}",
            put(add_reviewer).delete(remove_reviewer),
        )
        .route("/decorations/{id}", delete(delete_own))
        .route("/decorations/{id}/submission", put(submit).delete(withdraw))
        .route("/decorations/{id}/review", post(review))
        .route(
            "/decorations/images/{hash}",
            get(image).delete(remove_image),
        )
        .route("/decorations/images/{hash}/report", post(report))
        .route(
            "/decorations/images/{hash}/reports",
            delete(dismiss_reports),
        )
        .route("/decoration-proxy", get(proxy))
}

// ------------------------------------------------------------------ files

fn key(hash: &str) -> String {
    format!("decorations/{hash}")
}

fn not_found() -> ApiError {
    ApiError::not_found("decoration")
}

fn storage_failed(e: impl std::fmt::Display) -> ApiError {
    tracing::error!(error = %e, "decoration storage failed");
    ApiError::internal()
}

/// Serializes changes to what refers to an image, until the transaction
/// ends. Take several in sorted order.
async fn lock_hash(conn: &mut PgConnection, hash: &str) -> ApiResult<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('decoration:' || $1, 0))")
        .bind(hash)
        .execute(conn)
        .await?;
    Ok(())
}

/// Stores an image under its hash; the caller holds [`lock_hash`]. The hash
/// is short enough to construct two images that share it, so an image in use
/// is never replaced by a different one: otherwise someone could have a
/// harmless one approved and then swap it.
async fn store_image(
    state: &AppState,
    conn: &mut PgConnection,
    hash: &str,
    data: axum::body::Bytes,
) -> ApiResult<()> {
    if in_use(conn, hash).await? {
        let max = DecorationKind::Banner.max_bytes();
        match state.storage.get_bytes(&key(hash), max).await {
            Ok(stored) if stored == data => return Ok(()),
            Ok(_) => {
                tracing::warn!(hash, "refused a decoration with the hash of another image");
                return Err(ApiError::bad_request(
                    "invalid_image",
                    "another image has the same checksum; change this one slightly",
                ));
            }
            // Lost: restore it.
            Err(StorageError::NotFound) => {}
            Err(e) => return Err(storage_failed(e)),
        }
    }
    state
        .storage
        .put(&key(hash), data, "application/octet-stream")
        .await
        .map_err(storage_failed)
}

/// Whether a decoration or a local user still refers to the image.
async fn in_use(conn: &mut PgConnection, hash: &str) -> ApiResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM decorations WHERE hash = $1)
             OR EXISTS (SELECT 1 FROM users WHERE home_server IS NULL
                        AND (frame_hash = $1 OR nameplate_hash = $1 OR banner_hash = $1))",
    )
    .bind(hash)
    .fetch_one(conn)
    .await?)
}

/// Deletes the files (and reports) of those images nothing refers to
/// anymore. Call it after the change is committed; the cleanup task tries
/// again what fails.
pub async fn delete_unused(state: &AppState, hashes: Vec<String>) {
    for hash in hashes {
        if let Err(e) = try_delete_unused(state, &hash).await {
            tracing::warn!(hash, error = %e.message, "deleting unused decoration failed");
            let queued = async {
                super::unused_files::queue(&mut *state.db.acquire().await?, &key(&hash)).await
            };
            if let Err(e) = queued.await {
                tracing::warn!(hash, error = %e, "queueing unused decoration failed");
            }
        }
    }
}

pub(super) async fn try_delete_unused(state: &AppState, hash: &str) -> ApiResult<()> {
    let mut tx = state.db.begin().await?;
    lock_hash(&mut tx, hash).await?;
    if !in_use(&mut tx, hash).await? {
        sqlx::query("DELETE FROM decoration_reports WHERE hash = $1")
            .bind(hash)
            .execute(&mut *tx)
            .await?;
        state
            .storage
            .delete(&key(hash))
            .await
            .map_err(storage_failed)?;
    }
    tx.commit().await?;
    Ok(())
}

/// Every image the user made or wears, sorted.
pub async fn images_of(conn: &mut PgConnection, user: i64) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT hash FROM decorations WHERE creator_id = $1
         UNION SELECT h FROM users u, unnest(ARRAY[u.frame_hash, u.nameplate_hash, u.banner_hash]) h
               WHERE u.id = $1 AND h IS NOT NULL
         ORDER BY 1",
    )
    .bind(user)
    .fetch_all(conn)
    .await
}

/// Locks every image the user made or wears and returns them. Before
/// locking the user's row, like everywhere else.
pub async fn lock_images_of(conn: &mut PgConnection, user: i64) -> ApiResult<Vec<String>> {
    let hashes = images_of(conn, user).await?;
    for hash in &hashes {
        lock_hash(conn, hash).await?;
    }
    Ok(hashes)
}

/// Part of erasing an account: its decorations go (who wears them keeps
/// them). Returns the hashes to pass to [`delete_unused`] after the commit;
/// the caller clears what the user wears.
pub async fn forget_user(conn: &mut PgConnection, user: i64) -> ApiResult<Vec<String>> {
    let mut hashes: Vec<String> =
        sqlx::query_scalar("DELETE FROM decorations WHERE creator_id = $1 RETURNING hash")
            .bind(user)
            .fetch_all(&mut *conn)
            .await?;
    sqlx::query("DELETE FROM decoration_reports WHERE reporter_id = $1")
        .bind(user)
        .execute(&mut *conn)
        .await?;
    let worn: (Option<String>, Option<String>, Option<String>) =
        sqlx::query_as("SELECT frame_hash, nameplate_hash, banner_hash FROM users WHERE id = $1")
            .bind(user)
            .fetch_one(conn)
            .await?;
    hashes.extend([worn.0, worn.1, worn.2].into_iter().flatten());
    Ok(hashes)
}

async fn local_image(state: &AppState, hash: &str) -> ApiResult<Response> {
    if !valid_hash(hash) {
        return Err(not_found());
    }
    let bytes = state
        .storage
        .get_bytes(&key(hash), DecorationKind::Banner.max_bytes())
        .await
        .map_err(|e| unreadable(e, not_found()))?;
    cached_image(bytes, CACHE_CONTROL).ok_or_else(not_found)
}

/// `GET /decorations/images/{hash}` (public, like avatars).
async fn image(
    State(state): State<Arc<AppState>>,
    Path(hash): Path<String>,
) -> ApiResult<Response> {
    local_image(&state, &hash).await
}

#[derive(Deserialize)]
struct ProxyQuery {
    server: String,
    hash: String,
}

/// `GET /decoration-proxy?server=&hash=`: a decoration of another server's
/// user, fetched and cached here so that server never sees who looks.
async fn proxy(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(query): Query<ProxyQuery>,
) -> ApiResult<Response> {
    require_local(&state, me).await?;
    let server = query.server.to_ascii_lowercase();
    if server == state.config.server_name {
        return local_image(&state, &query.hash).await;
    }
    if !valid_hash(&query.hash) || rookla_proto::user_id::validate_server_name(&server).is_err() {
        return Err(not_found());
    }
    let max = DecorationKind::Banner.max_bytes();
    let cached = image_cache::key(&server, &query.hash);
    if let Some(bytes) = image_cache::get(&state, &cached, max).await {
        return cached_image(bytes, CACHE_CONTROL).ok_or_else(not_found);
    }
    state.rate_limit(
        &format!("decorationproxy:{me}"),
        state.config.limits.previews,
    )?;
    state.config.federation.check(&server)?;
    let doc = state
        .federation
        .discovery
        .get(&state.config.federation, &server)
        .await?;
    let url = format!(
        "{}/decorations/images/{}",
        doc.api_base_url.trim_end_matches('/'),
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
    .map_err(|_| not_found())?;
    if !status.is_success() || !genuine(&bytes, &query.hash, limits::DECORATION_SIDE_MAX) {
        return Err(not_found());
    }
    image_cache::put(&state, &cached, bytes.clone()).await;
    cached_image(bytes, CACHE_CONTROL).ok_or_else(not_found)
}

// ---------------------------------------------------------------- loading

#[derive(sqlx::FromRow)]
struct DecorationRow {
    d_id: i64,
    kind: String,
    name: String,
    hash: String,
    status: String,
    builtin: Option<String>,
    review_note: Option<String>,
    wearers: i64,
    /// The creator; NULL for built-in ones.
    id: Option<i64>,
    username: Option<String>,
    home_server: Option<String>,
    display_name: Option<String>,
    avatar_hash: Option<String>,
}

const DECORATION_SELECT: &str =
    "SELECT d.id AS d_id, d.kind, d.name, d.hash, d.status, d.builtin, d.review_note,
            (SELECT count(*) FROM users w WHERE w.home_server IS NULL
               AND (w.frame_hash = d.hash OR w.nameplate_hash = d.hash
                    OR w.banner_hash = d.hash)) AS wearers,
            u.id, u.username, u.home_server, u.display_name, u.avatar_hash
     FROM decorations d LEFT JOIN users u ON u.id = d.creator_id";

/// What every local user may put on: published, and the creator's account
/// isn't suspended.
const IN_GALLERY: &str = "d.status = 'published'
     AND NOT EXISTS (SELECT 1 FROM users c WHERE c.id = d.creator_id
                     AND c.suspended_at IS NOT NULL)";

fn to_decoration(state: &AppState, row: DecorationRow) -> ApiResult<Decoration> {
    let creator = match (row.id, row.username, row.display_name) {
        (Some(id), Some(username), Some(display_name)) => Some(state.user_from_row(UserRow {
            id,
            username,
            home_server: row.home_server,
            display_name,
            avatar_hash: row.avatar_hash,
            ..Default::default()
        })),
        _ => None,
    };
    Ok(Decoration {
        id: sf(row.d_id),
        kind: DecorationKind::parse(&row.kind).ok_or_else(ApiError::internal)?,
        name: row.name,
        hash: row.hash,
        status: DecorationStatus::parse(&row.status).ok_or_else(ApiError::internal)?,
        creator,
        builtin: row.builtin,
        review_note: row.review_note,
        users: row.wearers as u64,
    })
}

async fn fetch_own(state: &AppState, me: Snowflake, id: Snowflake) -> ApiResult<Decoration> {
    let row: DecorationRow = sqlx::query_as(AssertSqlSafe(format!(
        "{DECORATION_SELECT} WHERE d.id = $1 AND d.creator_id = $2"
    )))
    .bind(db_id(id))
    .bind(db_id(me))
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    to_decoration(state, row)
}

async fn is_reviewer(state: &AppState, me: Snowflake) -> ApiResult<bool> {
    if is_admin(state, me).await? {
        return Ok(true);
    }
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM decoration_reviewers WHERE user_id = $1)")
            .bind(db_id(me))
            .fetch_one(&state.db)
            .await?,
    )
}

async fn require_reviewer(state: &AppState, me: Snowflake) -> ApiResult<()> {
    if is_reviewer(state, me).await? {
        Ok(())
    } else {
        Err(ApiError::forbidden())
    }
}

/// Submissions and reported images `me` can decide about; 0 for everyone
/// who isn't a reviewer. Appointed reviewers can't decide about their own
/// submissions (see [`review`]).
pub async fn open_reviews(state: &AppState, me: Snowflake) -> ApiResult<u64> {
    if !is_reviewer(state, me).await? {
        return Ok(0);
    }
    let open: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM decorations
                 WHERE status = 'pending' AND ($1 OR creator_id IS DISTINCT FROM $2))
              + (SELECT count(DISTINCT hash) FROM decoration_reports)",
    )
    .bind(is_admin(state, me).await?)
    .bind(db_id(me))
    .fetch_one(&state.db)
    .await?;
    Ok(open as u64)
}

// -------------------------------------------------------- own decorations

/// `GET /users/@me/decorations`
async fn mine(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<MyDecorations>> {
    require_local(&state, me).await?;
    let rows: Vec<DecorationRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{DECORATION_SELECT} WHERE d.creator_id = $1 ORDER BY d.id DESC"
    )))
    .bind(db_id(me))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(MyDecorations {
        items: rows
            .into_iter()
            .map(|r| to_decoration(&state, r))
            .collect::<ApiResult<_>>()?,
        can_review: is_reviewer(&state, me).await?,
        can_manage_reviewers: is_admin(&state, me).await?,
        open_reviews: open_reviews(&state, me).await?,
    }))
}

#[derive(Deserialize)]
struct UploadQuery {
    kind: DecorationKind,
    name: String,
}

/// `POST /decorations?kind=&name=` (body: the image)
async fn upload(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(query): Query<UploadQuery>,
    body: Body,
) -> ApiResult<(StatusCode, Json<Decoration>)> {
    require_local(&state, me).await?;
    state.rate_limit(&format!("upload:{me}"), state.config.limits.uploads)?;
    let name = validate_text(&query.name, limits::DECORATION_NAME_MAX, "name")?;
    let _slot = UploadSlot::take(me)?;
    let (data, hash) = prepare_image(
        body,
        "decorations",
        query.kind.max_bytes(),
        limits::DECORATION_SIDE_MAX,
    )
    .await?;
    let id = state.ids.next();
    let mut tx = state.db.begin().await?;
    // Always before rows of users, like everywhere else.
    lock_hash(&mut tx, &hash).await?;
    // Serializes the user's own uploads, so the limit holds.
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(db_id(me))
        .execute(&mut *tx)
        .await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM decorations WHERE creator_id = $1")
        .bind(db_id(me))
        .fetch_one(&mut *tx)
        .await?;
    if count >= limits::DECORATIONS_PER_USER {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "too_many_decorations",
            format!(
                "at most {} decorations per user; delete one first",
                limits::DECORATIONS_PER_USER
            ),
        ));
    }
    store_image(&state, &mut tx, &hash, data).await?;
    sqlx::query(
        "INSERT INTO decorations (id, creator_id, kind, name, hash) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(db_id(id))
    .bind(db_id(me))
    .bind(query.kind.as_str())
    .bind(&name)
    .bind(&hash)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(fetch_own(&state, me, id).await?)))
}

/// `DELETE /decorations/{id}`: the creator deletes it. Whoever wears it
/// keeps it.
async fn delete_own(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(id): Path<Snowflake>,
) -> ApiResult<StatusCode> {
    let hash: String = sqlx::query_scalar(
        "DELETE FROM decorations WHERE id = $1 AND creator_id = $2 RETURNING hash",
    )
    .bind(db_id(id))
    .bind(db_id(me))
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    delete_unused(&state, vec![hash]).await;
    reviews::decorations_changed(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

/// `PUT /decorations/{id}/submission`: asks for it to be put into the
/// gallery. Does nothing if it already waits or is published.
async fn submit(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(id): Path<Snowflake>,
) -> ApiResult<Json<Decoration>> {
    sqlx::query(
        "UPDATE decorations SET status = 'pending', review_note = NULL
         WHERE id = $1 AND creator_id = $2 AND status IN ('private', 'rejected')",
    )
    .bind(db_id(id))
    .bind(db_id(me))
    .execute(&state.db)
    .await?;
    reviews::decorations_changed(&state).await;
    Ok(Json(fetch_own(&state, me, id).await?))
}

/// `DELETE /decorations/{id}/submission`: takes it back out of the gallery
/// or the review queue. Whoever wears it keeps it.
async fn withdraw(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(id): Path<Snowflake>,
) -> ApiResult<Json<Decoration>> {
    sqlx::query(
        "UPDATE decorations SET status = 'private'
         WHERE id = $1 AND creator_id = $2 AND status IN ('pending', 'published')",
    )
    .bind(db_id(id))
    .bind(db_id(me))
    .execute(&state.db)
    .await?;
    reviews::decorations_changed(&state).await;
    Ok(Json(fetch_own(&state, me, id).await?))
}

/// Answer of [`wear`]: both places that show what the user wears.
#[derive(Serialize)]
struct Worn {
    user: User,
    profile: UserProfile,
}

/// `PUT /users/@me/decorations`
async fn wear(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<WearDecorationsRequest>,
) -> ApiResult<Json<Worn>> {
    require_local(&state, me).await?;
    let wanted = [
        (DecorationKind::Frame, "frame_hash", req.frame),
        (DecorationKind::Nameplate, "nameplate_hash", req.nameplate),
        (DecorationKind::Banner, "banner_hash", req.banner),
    ];
    let mut hashes: Vec<&str> = wanted
        .iter()
        .filter_map(|(_, _, h)| h.as_deref())
        .filter(|h| !h.is_empty())
        .collect();
    hashes.sort_unstable();
    hashes.dedup();

    let mut tx = state.db.begin().await?;
    for hash in &hashes {
        lock_hash(&mut tx, hash).await?;
    }
    let mut replaced = Vec::new();
    for (kind, column, hash) in &wanted {
        let Some(hash) = hash.as_deref() else {
            continue;
        };
        let old: Option<String> = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT {column} FROM users WHERE id = $1 FOR UPDATE"
        )))
        .bind(db_id(me))
        .fetch_one(&mut *tx)
        .await?;
        if old.as_deref().unwrap_or("") == hash {
            continue;
        }
        if !hash.is_empty() {
            let allowed: bool = sqlx::query_scalar(AssertSqlSafe(format!(
                "SELECT EXISTS (SELECT 1 FROM decorations d
                  WHERE d.hash = $1 AND d.kind = $2
                    AND (d.creator_id = $3 OR ({IN_GALLERY})))"
            )))
            .bind(hash)
            .bind(kind.as_str())
            .bind(db_id(me))
            .fetch_one(&mut *tx)
            .await?;
            if !allowed {
                return Err(not_found());
            }
        }
        sqlx::query(AssertSqlSafe(format!(
            "UPDATE users SET {column} = NULLIF($2, '') WHERE id = $1"
        )))
        .bind(db_id(me))
        .bind(hash)
        .execute(&mut *tx)
        .await?;
        replaced.extend(old);
    }
    let queued = crate::federation::queue_profile(&mut tx, &state, me).await?;
    tx.commit().await?;
    delete_unused(&state, replaced).await;
    super::users::profile_changed(&state, me, queued).await?;
    Ok(Json(Worn {
        user: load_user(&state, me).await?,
        profile: super::profiles::own_profile(&state, me).await?,
    }))
}

// ---------------------------------------------------------------- gallery

#[derive(Deserialize)]
struct GalleryQuery {
    kind: Option<DecorationKind>,
    /// Part of the decoration's or its creator's name.
    q: Option<String>,
    /// With `q`: also these built-in ones (comma-separated ids), whose
    /// translated names only the client knows.
    builtin: Option<String>,
    before: Option<Snowflake>,
}

/// `GET /decorations?kind=&q=&builtin=&before=`: the gallery, newest first.
async fn gallery(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(query): Query<GalleryQuery>,
) -> ApiResult<Json<Vec<Decoration>>> {
    require_local(&state, me).await?;
    let rows: Vec<DecorationRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{DECORATION_SELECT}
         WHERE {IN_GALLERY} AND d.id < $1 AND ($2::text IS NULL OR d.kind = $2)
           AND ($3 = '' OR strpos(lower(d.name), $3) > 0 OR d.builtin = ANY($4)
                OR strpos(lower(u.display_name), $3) > 0 OR strpos(lower(u.username), $3) > 0)
         ORDER BY d.id DESC LIMIT {}",
        limits::DECORATION_PAGE
    )))
    .bind(query.before.map(db_id).unwrap_or(i64::MAX))
    .bind(query.kind.map(DecorationKind::as_str))
    .bind(query.q.unwrap_or_default().trim().to_lowercase())
    .bind(
        query
            .builtin
            .unwrap_or_default()
            .split(',')
            .filter(|id| !id.is_empty())
            .take(100)
            .map(str::to_owned)
            .collect::<Vec<_>>(),
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| to_decoration(&state, r))
            .collect::<ApiResult<_>>()?,
    ))
}

/// `POST /decorations/images/{hash}/report`: tells the reviewers about an
/// image a local user wears or the gallery shows. Once per user.
async fn report(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(hash): Path<String>,
    Json(req): Json<ReportDecorationRequest>,
) -> ApiResult<StatusCode> {
    require_local(&state, me).await?;
    state.rate_limit(&format!("report:{me}"), state.config.limits.reports)?;
    let reason = if req.reason.trim().is_empty() {
        String::new()
    } else {
        validate_text(&req.reason, REASON_MAX, "reason")?
    };
    let mut tx = state.db.begin().await?;
    lock_hash(&mut tx, &hash).await?;
    if !in_use(&mut tx, &hash).await? {
        return Err(not_found());
    }
    sqlx::query(
        "INSERT INTO decoration_reports (hash, reporter_id, reason) VALUES ($1, $2, $3)
         ON CONFLICT (hash, reporter_id) DO UPDATE SET reason = EXCLUDED.reason",
    )
    .bind(&hash)
    .bind(db_id(me))
    .bind(&reason)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    reviews::decorations_changed(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

// ----------------------------------------------------------------- review

#[derive(sqlx::FromRow)]
struct ReportedRow {
    hash: String,
    reasons: Vec<String>,
    /// From the decoration, or else from how it is worn.
    kind: Option<String>,
    name: Option<String>,
    creator_id: Option<i64>,
    wearers: i64,
}

/// `GET /decorations/review`
async fn review_queue(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<DecorationReviewQueue>> {
    require_reviewer(&state, me).await?;
    let pending: Vec<DecorationRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{DECORATION_SELECT} WHERE d.status = 'pending' ORDER BY d.id LIMIT {}",
        limits::DECORATION_PAGE
    )))
    .fetch_all(&state.db)
    .await?;
    let rows: Vec<ReportedRow> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT r.hash, r.reasons, d.name, d.creator_id,
                COALESCE(d.kind,
                    CASE WHEN EXISTS (SELECT 1 FROM users WHERE frame_hash = r.hash) THEN 'frame'
                         WHEN EXISTS (SELECT 1 FROM users WHERE nameplate_hash = r.hash)
                         THEN 'nameplate' ELSE 'banner' END) AS kind,
                (SELECT count(*) FROM users w WHERE w.home_server IS NULL
                   AND (w.frame_hash = r.hash OR w.nameplate_hash = r.hash
                        OR w.banner_hash = r.hash)) AS wearers
         FROM (SELECT hash, array_agg(reason ORDER BY created_at) AS reasons,
                      min(created_at) AS first
               FROM decoration_reports GROUP BY hash) r
         LEFT JOIN LATERAL (SELECT name, kind, creator_id FROM decorations
                            WHERE hash = r.hash ORDER BY id LIMIT 1) d ON true
         ORDER BY r.first LIMIT {}",
        limits::DECORATION_PAGE
    )))
    .fetch_all(&state.db)
    .await?;
    let mut reported = Vec::with_capacity(rows.len());
    for row in rows {
        let creator = match row.creator_id {
            Some(id) => Some(load_user(&state, sf(id)).await?),
            None => None,
        };
        reported.push(ReportedDecoration {
            hash: row.hash,
            kind: row
                .kind
                .as_deref()
                .and_then(DecorationKind::parse)
                .ok_or_else(ApiError::internal)?,
            name: row.name,
            creator,
            users: row.wearers as u64,
            reasons: row.reasons.into_iter().filter(|r| !r.is_empty()).collect(),
        });
    }
    Ok(Json(DecorationReviewQueue {
        pending: pending
            .into_iter()
            .map(|r| to_decoration(&state, r))
            .collect::<ApiResult<_>>()?,
        reported,
    }))
}

/// `POST /decorations/{id}/review`: accepts or rejects a submission.
/// Appointed reviewers can't decide about their own.
async fn review(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(id): Path<Snowflake>,
    Json(req): Json<ReviewDecorationRequest>,
) -> ApiResult<StatusCode> {
    require_reviewer(&state, me).await?;
    let admin = is_admin(&state, me).await?;
    let note = req
        .note
        .as_deref()
        .filter(|n| !n.trim().is_empty())
        .map(|n| validate_text(n, REASON_MAX, "note"))
        .transpose()?;
    let mut tx = state.db.begin().await?;
    let (creator, name): (Option<i64>, String) = sqlx::query_as(
        "SELECT creator_id, name FROM decorations WHERE id = $1 AND status = 'pending' FOR UPDATE",
    )
    .bind(db_id(id))
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    if creator == Some(db_id(me)) && !admin {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "own_decoration",
            "someone else has to review your decorations",
        ));
    }
    let (status, action) = if req.approve {
        ("published", operator::DECORATION_APPROVE)
    } else {
        ("rejected", operator::DECORATION_REJECT)
    };
    sqlx::query("UPDATE decorations SET status = $2, review_note = $3 WHERE id = $1")
        .bind(db_id(id))
        .bind(status)
        .bind(&note)
        .execute(&mut *tx)
        .await?;
    let mut details = vec![("name", name.as_str())];
    if let Some(note) = &note {
        details.push(("reason", note));
    }
    record_operator_in(&mut tx, &state, me, action, creator.map(sf), &details).await?;
    tx.commit().await?;
    reviews::decorations_changed(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /decorations/images/{hash}`: a reviewer removes an image from
/// the gallery, its creator and every local user who wears it.
async fn remove_image(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(hash): Path<String>,
) -> ApiResult<StatusCode> {
    require_reviewer(&state, me).await?;
    let mut tx = state.db.begin().await?;
    lock_hash(&mut tx, &hash).await?;
    let removed: Vec<(Option<i64>, String)> =
        sqlx::query_as("DELETE FROM decorations WHERE hash = $1 RETURNING creator_id, name")
            .bind(&hash)
            .fetch_all(&mut *tx)
            .await?;
    let wearers: Vec<i64> = sqlx::query_scalar(
        "UPDATE users SET frame_hash = NULLIF(frame_hash, $1),
                nameplate_hash = NULLIF(nameplate_hash, $1),
                banner_hash = NULLIF(banner_hash, $1)
         WHERE home_server IS NULL
           AND (frame_hash = $1 OR nameplate_hash = $1 OR banner_hash = $1)
         RETURNING id",
    )
    .bind(&hash)
    .fetch_all(&mut *tx)
    .await?;
    if removed.is_empty() && wearers.is_empty() {
        return Err(not_found());
    }
    // Here and not only with the file, whose deletion can fail.
    sqlx::query("DELETE FROM decoration_reports WHERE hash = $1")
        .bind(&hash)
        .execute(&mut *tx)
        .await?;
    let (creator, name) = removed.into_iter().next().unwrap_or((None, String::new()));
    record_operator_in(
        &mut tx,
        &state,
        me,
        operator::DECORATION_REMOVE,
        creator.map(sf),
        &[("name", &name), ("count", &wearers.len().to_string())],
    )
    .await?;
    let mut changed = Vec::with_capacity(wearers.len());
    for id in wearers {
        let queued = crate::federation::queue_profile(&mut tx, &state, sf(id)).await?;
        changed.push((sf(id), queued));
    }
    tx.commit().await?;
    delete_unused(&state, vec![hash]).await;
    reviews::decorations_changed(&state).await;
    for (user, queued) in changed {
        super::users::profile_changed(&state, user, queued).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /decorations/images/{hash}/reports`: nothing wrong with it.
async fn dismiss_reports(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(hash): Path<String>,
) -> ApiResult<StatusCode> {
    require_reviewer(&state, me).await?;
    sqlx::query("DELETE FROM decoration_reports WHERE hash = $1")
        .bind(&hash)
        .execute(&state.db)
        .await?;
    reviews::decorations_changed(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

// -------------------------------------------------------------- reviewers

/// `GET /decorations/reviewers` (operators): the appointed reviewers.
async fn reviewers(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<Vec<User>>> {
    require_admin(&state, me).await?;
    let rows: Vec<UserRow> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {USER_COLUMNS} FROM users
         WHERE id IN (SELECT user_id FROM decoration_reviewers) ORDER BY username"
    )))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter().map(|r| state.user_from_row(r)).collect(),
    ))
}

async fn local_user_id(state: &AppState, username: &str) -> ApiResult<i64> {
    sqlx::query_scalar(
        "SELECT id FROM users WHERE lower(username) = lower($1) AND home_server IS NULL
           AND deleted_at IS NULL",
    )
    .bind(username)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("user"))
}

/// `PUT /decorations/reviewers/{username}` (operators)
async fn add_reviewer(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(username): Path<String>,
) -> ApiResult<Json<User>> {
    require_admin(&state, me).await?;
    let id = local_user_id(&state, &username).await?;
    let mut tx = state.db.begin().await?;
    let added = sqlx::query(
        "INSERT INTO decoration_reviewers (user_id) VALUES ($1) ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if added.rows_affected() == 1 {
        let action = operator::DECORATION_REVIEWER_ADD;
        record_operator_in(&mut tx, &state, me, action, Some(sf(id)), &[]).await?;
    }
    tx.commit().await?;
    reviews::reviewer_changed(&state, sf(id));
    Ok(Json(load_user(&state, sf(id)).await?))
}

/// `DELETE /decorations/reviewers/{username}` (operators)
async fn remove_reviewer(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(username): Path<String>,
) -> ApiResult<StatusCode> {
    require_admin(&state, me).await?;
    let id = local_user_id(&state, &username).await?;
    let mut tx = state.db.begin().await?;
    let removed = sqlx::query("DELETE FROM decoration_reviewers WHERE user_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if removed.rows_affected() == 1 {
        let action = operator::DECORATION_REVIEWER_REMOVE;
        record_operator_in(&mut tx, &state, me, action, Some(sf(id)), &[]).await?;
    }
    tx.commit().await?;
    reviews::reviewer_changed(&state, sf(id));
    Ok(StatusCode::NO_CONTENT)
}

// --------------------------------------------------------------- built-in

struct Builtin {
    /// Stable; clients translate it (`decorations.builtin.<id>`).
    id: &'static str,
    kind: DecorationKind,
    name: &'static str,
    image: &'static [u8],
}

macro_rules! builtin {
    ($kind:ident, $id:literal, $name:literal) => {
        Builtin {
            id: $id,
            kind: DecorationKind::$kind,
            name: $name,
            image: include_bytes!(concat!("../../assets/decorations/", $id, ".webp")),
        }
    };
}

/// The starter set, drawn by `scripts/decorations/render.mjs`.
static BUILTIN: &[Builtin] = &[
    builtin!(Banner, "banner_rooks", "Rook skyline"),
    builtin!(Banner, "banner_aurora", "Aurora"),
    builtin!(Banner, "banner_sunset", "Synth sunset"),
    builtin!(Banner, "banner_waves", "Paper waves"),
    builtin!(Nameplate, "plate_galaxy", "Galaxy"),
    builtin!(Nameplate, "plate_embers", "Embers"),
    builtin!(Nameplate, "plate_circuit", "Circuit"),
    builtin!(Nameplate, "plate_forest", "Night forest"),
    builtin!(Nameplate, "plate_bubbles", "Bubbles"),
    builtin!(Frame, "frame_castle", "Castle wall"),
    builtin!(Frame, "frame_crown", "Crown"),
    builtin!(Frame, "frame_pixel", "Pixel fire"),
    builtin!(Frame, "frame_leaves", "Leaf wreath"),
    builtin!(Frame, "frame_orbit", "Orbit"),
    builtin!(Frame, "frame_cat", "Cat ears"),
    builtin!(Frame, "frame_duck", "Rubber duck"),
];

/// Adds built-in decorations this server hasn't had yet to the gallery.
pub async fn seed(state: &AppState) -> ApiResult<()> {
    for item in BUILTIN {
        let mut tx = state.db.begin().await?;
        let new = sqlx::query(
            "INSERT INTO decoration_seeds (builtin) VALUES ($1) ON CONFLICT DO NOTHING",
        )
        .bind(item.id)
        .execute(&mut *tx)
        .await?;
        if new.rows_affected() == 0 {
            continue;
        }
        let (data, hash) = prepare_image(
            Body::from(item.image),
            item.name,
            item.kind.max_bytes(),
            limits::DECORATION_SIDE_MAX,
        )
        .await?;
        lock_hash(&mut tx, &hash).await?;
        store_image(state, &mut tx, &hash, data).await?;
        sqlx::query(
            "INSERT INTO decorations (id, builtin, kind, name, hash, status)
             VALUES ($1, $2, $3, $4, $5, 'published')",
        )
        .bind(db_id(state.ids.next()))
        .bind(item.id)
        .bind(item.kind.as_str())
        .bind(item.name)
        .bind(&hash)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    }
    Ok(())
}
