//! Link previews, fetched by the server on behalf of its own users.
//!
//! Clients never contact linked sites themselves, so those sites don't
//! learn users' IP addresses: the home server fetches the page, extracts
//! its metadata ([`html`]) and proxies the preview image. Safeguards:
//!
//! - Only local users, rate limited per user; `ROOKLA_LINK_PREVIEWS=off`
//!   disables the feature.
//! - Every hop (redirects are followed manually, at most
//!   [`MAX_REDIRECTS`]) is resolved and checked against private, loopback
//!   and link-local addresses, then pinned to the checked addresses
//!   (no DNS rebinding). Short timeouts, size limits, no cookies.
//! - Pages are read only up to [`HTML_MAX_BYTES`]; images must be PNG,
//!   JPEG, GIF or WebP by their magic bytes (never SVG) and come only from
//!   URLs that appeared in a cached preview, so the image endpoint is no
//!   open proxy.
//! - Results (also failures) are cached in `link_previews`.

pub mod html;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use axum::extract::{Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use reqwest::Url;
use rookla_proto::api::{LinkPreview, LinkPreviewQuery};

use crate::api::account::require_local;
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::federation::http::{is_public, OutboundError};
use crate::state::AppState;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const RESOLVE_TIMEOUT: Duration = CONNECT_TIMEOUT;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
/// Pages are read up to this size; the metadata is in the head.
pub const HTML_MAX_BYTES: usize = 512 * 1024;
/// Largest preview image.
pub const IMAGE_MAX_BYTES: usize = 5 * 1024 * 1024;
/// Largest preview image passed on, in pixels.
const IMAGE_MAX_PIXELS: u64 = 40_000_000;
pub const MAX_REDIRECTS: usize = 3;
const URL_MAX: usize = 2048;
/// How long previews and failures are cached.
const CACHE_HOURS: i32 = 24;
const FAILURE_CACHE_HOURS: i32 = 1;
const USER_AGENT: &str = concat!(
    "Mozilla/5.0 (compatible; RooklaBot/",
    env!("CARGO_PKG_VERSION"),
    "; link preview)"
);

#[derive(Debug, Clone)]
pub struct PreviewConfig {
    pub enabled: bool,
    /// Allow private and loopback targets (tests and local development
    /// only: `ROOKLA_LINK_PREVIEWS_ALLOW_PRIVATE=on`).
    pub allow_private: bool,
}

impl PreviewConfig {
    pub fn from_env() -> Result<Self> {
        let flag = |name: &str, default: bool| -> Result<bool> {
            match std::env::var(name).ok().as_deref().map(str::trim) {
                None | Some("") => Ok(default),
                Some("on") => Ok(true),
                Some("off") => Ok(false),
                Some(other) => anyhow::bail!("{name} must be on or off, got {other:?}"),
            }
        };
        Ok(Self {
            enabled: flag("ROOKLA_LINK_PREVIEWS", true)?,
            allow_private: flag("ROOKLA_LINK_PREVIEWS_ALLOW_PRIVATE", false)?,
        })
    }
}

fn no_preview() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "no_preview",
        "no preview for this link",
    )
}

/// Accepts http(s) URLs without credentials and drops the fragment.
pub fn normalize(raw: &str) -> Option<Url> {
    if raw.len() > URL_MAX || raw.chars().any(html::is_bidi_control) {
        return None;
    }
    let mut url = Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    url.set_fragment(None);
    Some(url)
}

struct Fetched {
    url: Url,
    content_type: String,
    body: Vec<u8>,
}

/// GETs `url`, following up to [`MAX_REDIRECTS`] redirects; every hop is
/// checked. With `truncate`, bodies longer than `max` are cut; otherwise
/// they are refused.
async fn fetch(
    config: &PreviewConfig,
    mut url: Url,
    accept: &'static str,
    max: usize,
    truncate: bool,
) -> Result<Fetched, OutboundError> {
    for _ in 0..=MAX_REDIRECTS {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(OutboundError::SchemeNotAllowed);
        }
        let host = url.host_str().ok_or(OutboundError::InvalidUrl)?.to_owned();
        let port = url
            .port_or_known_default()
            .ok_or(OutboundError::InvalidUrl)?;
        let addrs: Vec<SocketAddr> = match host.trim_matches(['[', ']']).parse::<IpAddr>() {
            Ok(ip) => vec![SocketAddr::new(ip, port)],
            // The client's timeouts don't cover this.
            Err(_) => tokio::time::timeout(
                RESOLVE_TIMEOUT,
                tokio::net::lookup_host((host.as_str(), port)),
            )
            .await
            .map_err(|_| OutboundError::Resolve)?
            .map_err(|_| OutboundError::Resolve)?
            .collect(),
        };
        if addrs.is_empty() {
            return Err(OutboundError::Resolve);
        }
        if !config.allow_private && addrs.iter().any(|a| !is_public(a.ip())) {
            return Err(OutboundError::ForbiddenAddress);
        }
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .no_proxy()
            .resolve_to_addrs(&host, &addrs)
            .user_agent(USER_AGENT)
            .build()
            .map_err(|e| OutboundError::Request(e.to_string()))?;
        let mut response = client
            .get(url.clone())
            .header(header::ACCEPT, accept)
            .send()
            .await
            .map_err(|e| OutboundError::Request(e.to_string()))?;
        let status = response.status();
        if status.is_redirection() {
            let location = response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or(OutboundError::InvalidUrl)?;
            url = url.join(location).map_err(|_| OutboundError::InvalidUrl)?;
            if url.as_str().len() > URL_MAX {
                return Err(OutboundError::InvalidUrl);
            }
            continue;
        }
        if !status.is_success() {
            return Err(OutboundError::Request(format!("status {status}")));
        }
        if !truncate && response.content_length().is_some_and(|l| l > max as u64) {
            return Err(OutboundError::TooLarge);
        }
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| OutboundError::Request(e.to_string()))?
        {
            if body.len() + chunk.len() > max {
                if !truncate {
                    return Err(OutboundError::TooLarge);
                }
                body.extend_from_slice(&chunk[..max - body.len()]);
                break;
            }
            body.extend_from_slice(&chunk);
        }
        return Ok(Fetched {
            url,
            content_type,
            body,
        });
    }
    Err(OutboundError::Request("too many redirects".into()))
}

/// Image type by magic bytes; only formats browsers render safely.
pub fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Builds a preview from a fetched page (or image).
fn build(requested: &Url, fetched: &Fetched) -> Option<LinkPreview> {
    let url = requested.to_string();
    if fetched.content_type.starts_with("image/") {
        sniff_image(&fetched.body)?;
        return Some(LinkPreview {
            image: Some(url.clone()),
            url,
            title: None,
            description: None,
            site_name: None,
        });
    }
    if !(fetched.content_type.starts_with("text/html")
        || fetched.content_type.starts_with("application/xhtml"))
    {
        return None;
    }
    let meta = html::extract(&String::from_utf8_lossy(&fetched.body));
    let image = meta
        .image
        .and_then(|i| fetched.url.join(&i).ok())
        .and_then(|i| normalize(i.as_str()))
        .map(|i| i.to_string());
    if meta.title.is_none() && meta.description.is_none() && image.is_none() {
        return None;
    }
    Some(LinkPreview {
        url,
        title: meta.title,
        description: meta.description,
        site_name: meta.site_name,
        image,
    })
}

fn enabled(state: &AppState) -> ApiResult<()> {
    if state.config.previews.enabled {
        Ok(())
    } else {
        Err(no_preview())
    }
}

/// `GET /link-preview?url=`: the preview of a page, from cache or fetched.
pub async fn preview(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(query): Query<LinkPreviewQuery>,
) -> ApiResult<Json<LinkPreview>> {
    enabled(&state)?;
    require_local(&state, me).await?;
    let url = normalize(&query.url).ok_or_else(no_preview)?;
    let key = url.to_string();

    let cached: Option<Option<String>> = sqlx::query_scalar(
        "SELECT preview::text FROM link_previews
         WHERE url = $1
           AND fetched_at > now() - make_interval(hours =>
                 CASE WHEN preview IS NULL THEN $2 ELSE $3 END)",
    )
    .bind(&key)
    .bind(FAILURE_CACHE_HOURS)
    .bind(CACHE_HOURS)
    .fetch_optional(&state.db)
    .await?;
    if let Some(cached) = cached {
        return cached
            .and_then(|p| serde_json::from_str(&p).ok())
            .map(Json)
            .ok_or_else(no_preview);
    }

    state.rate_limit(&format!("preview:{me}"), state.config.limits.previews)?;
    let preview = match fetch(
        &state.config.previews,
        url.clone(),
        "text/html,application/xhtml+xml;q=0.9,image/*;q=0.8",
        HTML_MAX_BYTES,
        true,
    )
    .await
    {
        Ok(fetched) => build(&url, &fetched),
        Err(err) => {
            tracing::debug!(error = %err, "link preview fetch failed");
            None
        }
    };
    sqlx::query(
        "INSERT INTO link_previews (url, preview, fetched_at) VALUES ($1, $2::jsonb, now())
         ON CONFLICT (url) DO UPDATE SET preview = EXCLUDED.preview, fetched_at = now()",
    )
    .bind(&key)
    .bind(
        preview
            .as_ref()
            .map(|p| serde_json::to_string(p).unwrap_or_default()),
    )
    .execute(&state.db)
    .await?;
    sqlx::query("DELETE FROM link_previews WHERE fetched_at < now() - interval '7 days'")
        .execute(&state.db)
        .await?;
    preview.map(Json).ok_or_else(no_preview)
}

/// `GET /link-preview/image?url=`: proxies the image of a cached preview.
pub async fn image(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(query): Query<LinkPreviewQuery>,
) -> ApiResult<Response> {
    enabled(&state)?;
    require_local(&state, me).await?;
    let url = normalize(&query.url).ok_or_else(no_preview)?;
    let known: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM link_previews
                        WHERE preview->>'image' = $1
                          AND fetched_at > now() - make_interval(hours => $2))",
    )
    .bind(url.as_str())
    .bind(CACHE_HOURS)
    .fetch_one(&state.db)
    .await?;
    if !known {
        return Err(no_preview());
    }
    state.rate_limit(&format!("preview:{me}"), state.config.limits.previews)?;
    let fetched = fetch(
        &state.config.previews,
        url,
        "image/png,image/jpeg,image/gif,image/webp",
        IMAGE_MAX_BYTES,
        false,
    )
    .await
    .map_err(|err| {
        tracing::debug!(error = %err, "link preview image fetch failed");
        no_preview()
    })?;
    let kind = sniff_image(&fetched.body).ok_or_else(no_preview)?;
    // A small file can still take a lot of memory to show.
    if crate::thumbnails::dimensions(&fetched.body)
        .is_some_and(|(w, h)| u64::from(w) * u64::from(h) > IMAGE_MAX_PIXELS)
    {
        return Err(no_preview());
    }
    let mut response = fetched.body.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=86400"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_urls() {
        assert_eq!(
            normalize("https://example.org/a?b=1#frag")
                .unwrap()
                .as_str(),
            "https://example.org/a?b=1"
        );
        assert!(normalize("javascript:alert(1)").is_none());
        assert!(normalize("ftp://example.org/").is_none());
        assert!(normalize("https://user:pw@example.org/").is_none());
        assert!(normalize("https://example.org/\u{202E}gpj.exe").is_none());
        assert!(normalize(&format!("https://example.org/{}", "a".repeat(3000))).is_none());
    }

    #[test]
    fn sniffs_images() {
        assert_eq!(sniff_image(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(sniff_image(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(sniff_image(b"GIF89a..."), Some("image/gif"));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_image(b"<svg xmlns=..."), None);
        assert_eq!(sniff_image(b"<html>"), None);
    }
}
