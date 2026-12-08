//! Signed server-to-server (S2S) requests.
//!
//! The origin signs method, path, both server names, a timestamp, a random
//! request id and the body digest with its Ed25519 server key. The receiver
//! verifies against the origin's discovery document, rejects clock skew over
//! five minutes and remembers request ids to reject replays.

use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::{Signature, Signer};
use reqwest::Url;
use rookla_proto::federation::{headers, s2s_signing_input, S2S_MAX_SKEW_SECS};
use rookla_proto::user_id::validate_server_name;
use serde::de::DeserializeOwned;
use serde::Serialize;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use super::{consume_nonce, http};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

fn rejected(message: &str) -> ApiError {
    ApiError::new(StatusCode::UNAUTHORIZED, "invalid_signature", message)
}

fn digest(body: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(body))
}

fn header(name: &'static str, value: &str) -> ApiResult<(HeaderName, HeaderValue)> {
    Ok((
        HeaderName::from_static(name),
        HeaderValue::from_str(value).map_err(|_| ApiError::internal())?,
    ))
}

/// Sends a signed POST to `{api_base_url}{suffix}` of `destination` and
/// decodes the JSON response.
pub async fn post<B: Serialize, R: DeserializeOwned>(
    state: &AppState,
    destination: &str,
    suffix: &str,
    body: &B,
) -> ApiResult<R> {
    post_limited(state, destination, suffix, body, http::MAX_RESPONSE_BYTES).await
}

/// Like [`post`] with a custom response size limit.
pub async fn post_limited<B: Serialize, R: DeserializeOwned>(
    state: &AppState,
    destination: &str,
    suffix: &str,
    body: &B,
    max_response: usize,
) -> ApiResult<R> {
    let cfg = &state.config.federation;
    cfg.check(destination)?;
    let doc = state.federation.discovery.get(cfg, destination).await?;
    let url = format!("{}{suffix}", doc.api_base_url.trim_end_matches('/'));
    let path = Url::parse(&url)
        .map_err(|_| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "federation_unreachable",
                "invalid API URL",
            )
        })?
        .path()
        .to_owned();

    let body = serde_json::to_vec(body).map_err(anyhow::Error::from)?;
    let timestamp = OffsetDateTime::now_utc().unix_timestamp();
    let mut rid = [0u8; 16];
    getrandom::fill(&mut rid).map_err(|e| anyhow::anyhow!("rng failed: {e}"))?;
    let request_id = URL_SAFE_NO_PAD.encode(rid);
    let origin = &state.config.server_name;
    let input = s2s_signing_input(
        "POST",
        &path,
        origin,
        destination,
        timestamp,
        &request_id,
        &digest(&body),
    );
    let signature = state.key.signing_key().sign(input.as_bytes());

    let mut map = HeaderMap::new();
    for (name, value) in [
        header(headers::ORIGIN, origin)?,
        header(headers::DESTINATION, destination)?,
        header(headers::TIMESTAMP, &timestamp.to_string())?,
        header(headers::REQUEST_ID, &request_id)?,
        header(headers::KEY_ID, state.key.key_id())?,
        header(
            headers::SIGNATURE,
            &URL_SAFE_NO_PAD.encode(signature.to_bytes()),
        )?,
    ] {
        map.insert(name, value);
    }

    let (status, response) = http::send_limited(
        cfg.insecure_http,
        reqwest::Method::POST,
        &url,
        map,
        Some(body),
        max_response,
    )
    .await?;
    if status.is_success() {
        return serde_json::from_slice(&response).map_err(|_| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "federation_unreachable",
                "invalid response",
            )
        });
    }
    // Pass through "not found" (e.g. unknown user); everything else is a
    // generic failure of the other side.
    if status == StatusCode::NOT_FOUND {
        return Err(ApiError::not_found("user"));
    }
    let code = serde_json::from_slice::<rookla_proto::api::ErrorBody>(&response)
        .map(|e| e.code)
        .unwrap_or_default();
    if code == "dm_not_allowed" {
        return Err(crate::api::privacy::dm_not_allowed());
    }
    tracing::warn!(%destination, %status, %code, "S2S request rejected");
    Err(ApiError::new(
        StatusCode::BAD_GATEWAY,
        "federation_rejected",
        "the other server rejected the request",
    ))
}

/// Verifies a signed S2S request and returns the origin server name.
pub async fn verify(
    state: &AppState,
    method: &Method,
    path: &str,
    request_headers: &HeaderMap,
    body: &[u8],
) -> ApiResult<String> {
    let get = |name: &str| {
        request_headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| rejected("missing signature headers"))
    };
    let origin = get(headers::ORIGIN)?.to_ascii_lowercase();
    let destination = get(headers::DESTINATION)?;
    let timestamp: i64 = get(headers::TIMESTAMP)?
        .parse()
        .map_err(|_| rejected("invalid timestamp"))?;
    let request_id = get(headers::REQUEST_ID)?;
    let key_id = get(headers::KEY_ID)?;
    let signature = URL_SAFE_NO_PAD
        .decode(get(headers::SIGNATURE)?)
        .ok()
        .and_then(|b| <[u8; 64]>::try_from(b.as_slice()).ok())
        .map(|b| Signature::from_bytes(&b))
        .ok_or_else(|| rejected("invalid signature encoding"))?;

    validate_server_name(&origin).map_err(|_| rejected("invalid origin"))?;
    if !destination.eq_ignore_ascii_case(&state.config.server_name) {
        return Err(rejected("wrong destination"));
    }
    if origin == state.config.server_name {
        return Err(rejected("origin is this server"));
    }
    state.config.federation.check(&origin)?;
    let now = OffsetDateTime::now_utc().unix_timestamp();
    if (now - timestamp).abs() > S2S_MAX_SKEW_SECS {
        return Err(rejected("timestamp outside allowed skew"));
    }
    if request_id.is_empty() || request_id.len() > 128 {
        return Err(rejected("invalid request id"));
    }

    let key = state
        .federation
        .discovery
        .key(&state.config.federation, &origin, key_id)
        .await?;
    let input = s2s_signing_input(
        method.as_str(),
        path,
        &origin,
        destination,
        timestamp,
        request_id,
        &digest(body),
    );
    key.verify_strict(input.as_bytes(), &signature)
        .map_err(|_| rejected("signature mismatch"))?;

    // Remember the id long enough to cover the whole skew window.
    let expires = OffsetDateTime::from_unix_timestamp(timestamp + 2 * S2S_MAX_SKEW_SECS)
        .map_err(|_| rejected("invalid timestamp"))?;
    if !consume_nonce(&state.db, &format!("req:{origin}:{request_id}"), expires).await? {
        return Err(rejected("replayed request"));
    }
    // The origin is up: resend what we parked for it.
    if let Err(e) = super::outbox::wake(state, &origin).await {
        tracing::warn!(%origin, code = e.code, "waking parked S2S notifications failed");
    }
    Ok(origin)
}
