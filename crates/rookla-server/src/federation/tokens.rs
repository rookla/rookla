//! Federation tokens: short-lived proofs from a home server that one of its
//! users wants to act on another server.

use std::time::Duration;

use axum::http::StatusCode;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use pasetors::claims::{Claims, ClaimsValidationRules};
use pasetors::keys::AsymmetricPublicKey;
use pasetors::token::UntrustedToken;
use pasetors::version4::V4;
use pasetors::{public, Public};
use rookla_proto::federation::{FEDERATION_TOKEN_MAX_TTL_SECS, FEDERATION_TOKEN_PURPOSE};
use rookla_proto::user_id::validate_server_name;
use rookla_proto::UserId;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::error::{validate_text, ApiError, ApiResult};
use crate::state::AppState;

pub const TOKEN_TTL: Duration = Duration::from_secs(FEDERATION_TOKEN_MAX_TTL_SECS);

fn invalid(message: &str) -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "invalid_federation_token",
        message,
    )
}

/// Issues a federation token for a local user, addressed to `audience`.
pub fn issue(
    state: &AppState,
    handle: &UserId,
    display_name: &str,
    look: &super::Look,
    audience: &str,
) -> ApiResult<String> {
    let mut jti = [0u8; 16];
    getrandom::fill(&mut jti).map_err(|e| anyhow::anyhow!("rng failed: {e}"))?;
    let build = || -> Result<Claims, pasetors::errors::Error> {
        let mut claims = Claims::new_expires_in(&TOKEN_TTL)?;
        claims.issuer(&state.config.server_name)?;
        claims.audience(audience)?;
        claims.subject(&handle.to_string())?;
        claims.token_identifier(&URL_SAFE_NO_PAD.encode(jti))?;
        claims.add_additional("display_name", display_name)?;
        for (claim, hash) in [
            ("avatar", &look.avatar),
            ("frame", &look.frame),
            ("nameplate", &look.nameplate),
        ] {
            if let Some(hash) = hash {
                claims.add_additional(claim, hash.as_str())?;
            }
        }
        claims.add_additional("kid", state.key.key_id())?;
        Ok(claims)
    };
    let claims = build().map_err(|e| anyhow::anyhow!("claims: {e}"))?;
    Ok(state
        .tokens
        .sign(&claims, FEDERATION_TOKEN_PURPOSE.as_bytes())?)
}

/// A verified federation token.
#[derive(Debug)]
pub struct Verified {
    pub issuer: String,
    pub handle: UserId,
    pub display_name: String,
    /// Avatar and decorations announced by the home server.
    pub look: super::Look,
    pub jti: String,
    pub expires_at: OffsetDateTime,
}

/// Verifies a federation token addressed to this server.
pub async fn verify(state: &AppState, token: &str) -> ApiResult<Verified> {
    let untrusted =
        UntrustedToken::<Public, V4>::try_from(token).map_err(|_| invalid("malformed token"))?;
    // Read issuer and key id before verification to find the right key;
    // everything is checked against the signature afterwards.
    let unverified: serde_json::Value = serde_json::from_slice(untrusted.untrusted_payload())
        .map_err(|_| invalid("malformed claims"))?;
    let issuer = unverified["iss"]
        .as_str()
        .ok_or_else(|| invalid("missing issuer"))?
        .to_ascii_lowercase();
    let key_id = unverified["kid"]
        .as_str()
        .ok_or_else(|| invalid("missing key id"))?;
    validate_server_name(&issuer).map_err(|_| invalid("invalid issuer"))?;
    if issuer == state.config.server_name {
        return Err(invalid("local users log in directly"));
    }
    state.config.federation.check(&issuer)?;

    let key = state
        .federation
        .discovery
        .key(&state.config.federation, &issuer, key_id)
        .await?;
    let public_key = AsymmetricPublicKey::<V4>::from(key.as_bytes())
        .map_err(|_| invalid("invalid issuer key"))?;
    let mut rules = ClaimsValidationRules::new();
    rules.validate_issuer_with(&issuer);
    rules.validate_audience_with(&state.config.server_name);
    let trusted = public::verify(
        &public_key,
        &untrusted,
        &rules,
        None,
        Some(FEDERATION_TOKEN_PURPOSE.as_bytes()),
    )
    .map_err(|_| invalid("signature or claims invalid"))?;
    let claims = trusted
        .payload_claims()
        .ok_or_else(|| invalid("missing claims"))?;

    let str_claim = |name: &str| claims.get_claim(name).and_then(|v| v.as_str());
    let expires_at = str_claim("exp")
        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
        .ok_or_else(|| invalid("invalid expiry"))?;
    let max_exp = OffsetDateTime::now_utc() + TOKEN_TTL + Duration::from_secs(60);
    if expires_at > max_exp {
        return Err(invalid("token lifetime too long"));
    }
    let handle: UserId = str_claim("sub")
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| invalid("invalid subject"))?;
    // A server may only vouch for its own users.
    if handle.server_name() != issuer {
        return Err(invalid("subject does not belong to issuer"));
    }
    let jti = str_claim("jti")
        .filter(|j| !j.is_empty() && j.len() <= 128)
        .ok_or_else(|| invalid("invalid token id"))?
        .to_owned();
    let display_name = str_claim("display_name")
        .and_then(|n| {
            validate_text(
                n,
                rookla_proto::api::limits::DISPLAY_NAME_MAX,
                "display_name",
            )
            .ok()
        })
        .unwrap_or_else(|| handle.localpart().to_owned());

    let hash_claim = |name: &str| str_claim(name).map(str::to_owned);
    let look = super::Look {
        avatar: hash_claim("avatar"),
        frame: hash_claim("frame"),
        nameplate: hash_claim("nameplate"),
    }
    .sanitized();

    Ok(Verified {
        issuer,
        handle,
        display_name,
        look,
        jti,
        expires_at,
    })
}
