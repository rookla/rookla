//! Self-written user profiles (bio, pronouns, colours).
//!
//! A profile lives at the user's home server and is not replicated. Clients
//! ask their own home server; it answers for its users and fetches other
//! servers' users there with a signed request.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{OriginalUri, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use rookla_proto::api::{is_profile_color, limits, UpdateProfileRequest, UserProfile};
use rookla_proto::federation::ProfileQuery;
use rookla_proto::UserId;
use serde::Deserialize;

use super::account::require_local;
use crate::auth::AuthUser;
use crate::error::{validate_text, ApiError, ApiResult};
use crate::federation::s2s;
use crate::state::{db_id, AppState};

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/users/@me/profile",
            get(my_profile).patch(update_my_profile),
        )
        .route("/profiles", get(profile))
        .route("/s2s/profile/query", post(s2s_query))
}

#[derive(sqlx::FromRow)]
struct ProfileRow {
    bio: String,
    pronouns: String,
    accent_color: Option<String>,
    banner_color: Option<String>,
}

impl From<ProfileRow> for UserProfile {
    fn from(row: ProfileRow) -> Self {
        Self {
            bio: row.bio,
            pronouns: row.pronouns,
            accent_color: row.accent_color,
            banner_color: row.banner_color,
        }
    }
}

fn no_profile() -> ApiError {
    ApiError::not_found("profile")
}

/// The profile of a local user; deleted and suspended accounts have none.
async fn local_profile(state: &AppState, username: &str) -> ApiResult<UserProfile> {
    let row: ProfileRow = sqlx::query_as(
        "SELECT bio, pronouns, accent_color, banner_color FROM users
         WHERE lower(username) = lower($1) AND home_server IS NULL
           AND deleted_at IS NULL AND suspended_at IS NULL",
    )
    .bind(username)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(no_profile)?;
    Ok(row.into())
}

/// `GET /users/@me/profile`
async fn my_profile(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<UserProfile>> {
    require_local(&state, me).await?;
    let row: ProfileRow =
        sqlx::query_as("SELECT bio, pronouns, accent_color, banner_color FROM users WHERE id = $1")
            .bind(db_id(me))
            .fetch_one(&state.db)
            .await?;
    Ok(Json(row.into()))
}

/// Empty (after trimming) clears the field.
fn optional_text(value: &str, max: usize, field: &str) -> ApiResult<String> {
    if value.trim().is_empty() {
        return Ok(String::new());
    }
    validate_text(value, max, field)
}

fn optional_color(value: &str, field: &str) -> ApiResult<Option<String>> {
    let value = value.trim().to_ascii_lowercase();
    if value.is_empty() {
        return Ok(None);
    }
    if !is_profile_color(&value) {
        return Err(ApiError::bad_request(
            "invalid_field",
            format!("{field} must be a colour like #1a2b3c"),
        ));
    }
    Ok(Some(value))
}

/// `PATCH /users/@me/profile`
async fn update_my_profile(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<UpdateProfileRequest>,
) -> ApiResult<Json<UserProfile>> {
    require_local(&state, me).await?;
    let bio = req
        .bio
        .as_deref()
        .map(|v| optional_text(v, limits::BIO_MAX, "bio"))
        .transpose()?;
    let pronouns = req
        .pronouns
        .as_deref()
        .map(|v| {
            let v = optional_text(v, limits::PRONOUNS_MAX, "pronouns")?;
            if v.contains('\n') {
                return Err(ApiError::bad_request(
                    "invalid_field",
                    "pronouns must be one line",
                ));
            }
            Ok(v)
        })
        .transpose()?;
    let accent = req
        .accent_color
        .as_deref()
        .map(|v| optional_color(v, "accent_color"))
        .transpose()?;
    let banner = req
        .banner_color
        .as_deref()
        .map(|v| optional_color(v, "banner_color"))
        .transpose()?;
    let row: ProfileRow = sqlx::query_as(
        "UPDATE users SET
             bio = COALESCE($2, bio),
             pronouns = COALESCE($3, pronouns),
             accent_color = CASE WHEN $4 THEN $5 ELSE accent_color END,
             banner_color = CASE WHEN $6 THEN $7 ELSE banner_color END
         WHERE id = $1
         RETURNING bio, pronouns, accent_color, banner_color",
    )
    .bind(db_id(me))
    .bind(bio)
    .bind(pronouns)
    .bind(accent.is_some())
    .bind(accent.flatten())
    .bind(banner.is_some())
    .bind(banner.flatten())
    .fetch_one(&state.db)
    .await?;
    Ok(Json(row.into()))
}

#[derive(Deserialize)]
struct ProfileParams {
    handle: String,
}

/// `GET /profiles?handle=`: any user's profile, for local users. Profiles
/// of other servers' users are fetched from their home server.
async fn profile(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(params): Query<ProfileParams>,
) -> ApiResult<Json<UserProfile>> {
    require_local(&state, me).await?;
    let handle: UserId = params.handle.parse().map_err(|_| no_profile())?;
    let server = handle.server_name();
    if server == state.config.server_name {
        return Ok(Json(local_profile(&state, handle.localpart()).await?));
    }
    state.rate_limit(&format!("profile:{me}"), state.config.limits.previews)?;
    let profile: UserProfile = s2s::post(
        &state,
        server,
        "/s2s/profile/query",
        &ProfileQuery {
            user: handle.clone(),
        },
    )
    .await
    .map_err(|e| {
        if e.status == StatusCode::NOT_FOUND {
            no_profile()
        } else {
            e
        }
    })?;
    Ok(Json(sanitize(profile)))
}

/// Applies our own limits to a profile from another server.
fn sanitize(profile: UserProfile) -> UserProfile {
    let clip = |s: String, max: usize| -> String {
        optional_text(&s, max, "").unwrap_or_else(|_| s.chars().take(max).collect())
    };
    let color = |c: Option<String>| c.filter(|c| is_profile_color(c));
    UserProfile {
        bio: clip(profile.bio, limits::BIO_MAX),
        pronouns: clip(profile.pronouns.replace('\n', " "), limits::PRONOUNS_MAX),
        accent_color: color(profile.accent_color),
        banner_color: color(profile.banner_color),
    }
}

/// `POST /s2s/profile/query` (signed): another server asks for the profile
/// of one of our users.
async fn s2s_query(
    State(state): State<Arc<AppState>>,
    crate::auth::ClientIp(ip): crate::auth::ClientIp,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<UserProfile>> {
    state.rate_limit(&format!("s2s-ip:{ip}"), state.config.limits.federation)?;
    let origin = s2s::verify(&state, &method, uri.path(), &headers, &body).await?;
    state.rate_limit(&format!("s2s:{origin}"), state.config.limits.federation)?;
    let query: ProfileQuery = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("invalid_body", "invalid profile query"))?;
    if query.user.server_name() != state.config.server_name {
        return Err(no_profile());
    }
    Ok(Json(local_profile(&state, query.user.localpart()).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_and_sanitizing() {
        assert!(is_profile_color("#a0b1c2"));
        assert!(!is_profile_color("#A0B1C2"));
        assert!(!is_profile_color("red"));
        assert!(!is_profile_color("#a0b1c2; x"));
        assert_eq!(
            optional_color(" #A0B1C2 ", "c").unwrap().as_deref(),
            Some("#a0b1c2")
        );
        assert_eq!(optional_color("", "c").unwrap(), None);
        assert!(optional_color("url(x)", "c").is_err());
        let p = sanitize(UserProfile {
            bio: "x".repeat(limits::BIO_MAX + 10),
            pronouns: "they\nthem".into(),
            accent_color: Some("javascript:".into()),
            banner_color: Some("#000000".into()),
        });
        assert_eq!(p.bio.chars().count(), limits::BIO_MAX);
        assert_eq!(p.pronouns, "they them");
        assert_eq!(p.accent_color, None);
        assert_eq!(p.banner_color.as_deref(), Some("#000000"));
    }
}
