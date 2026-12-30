//! Access and refresh tokens.
//!
//! - **Access tokens** are PASETO `v4.public` tokens signed with the server
//!   key. They are verified without a database lookup, which keeps API and
//!   gateway nodes stateless. Lifetime: [`ACCESS_TOKEN_TTL`].
//! - **Refresh tokens** are random opaque strings. Only their SHA-256 hash is
//!   stored. Each one can be used once; using it returns a new pair. Reusing
//!   an already used refresh token revokes its whole token family, because
//!   that indicates the token was stolen.

use std::time::Duration;

use anyhow::{anyhow, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::SigningKey;
use pasetors::claims::{Claims, ClaimsValidationRules};
use pasetors::keys::{AsymmetricPublicKey, AsymmetricSecretKey};
use pasetors::token::UntrustedToken;
use pasetors::version4::{PublicToken, V4};
use pasetors::Public;
use rookla_proto::Snowflake;
use sha2::{Digest, Sha256};

pub const ACCESS_TOKEN_TTL: Duration = Duration::from_secs(15 * 60);
pub const REFRESH_TOKEN_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Implicit assertion binding a token to its purpose, so tokens issued for
/// other purposes (e.g. federation) can never be used as access tokens.
const ACCESS_PURPOSE: &[u8] = b"rookla:access:v1";
/// Purpose of media tokens: read access to one attachment, carried in a URL
/// so `<video>`/`<audio>` can stream it with range requests.
const MEDIA_PURPOSE: &[u8] = b"rookla:media:v1";
pub const MEDIA_TOKEN_TTL: Duration = Duration::from_secs(4 * 60 * 60);

pub struct TokenService {
    secret: AsymmetricSecretKey<V4>,
    public: AsymmetricPublicKey<V4>,
    server_name: String,
}

impl TokenService {
    pub fn new(signing_key: &SigningKey, server_name: &str) -> Result<Self> {
        let secret = AsymmetricSecretKey::<V4>::from(&signing_key.to_keypair_bytes())
            .map_err(|e| anyhow!("invalid secret key: {e}"))?;
        let public = AsymmetricPublicKey::<V4>::from(signing_key.verifying_key().as_bytes())
            .map_err(|e| anyhow!("invalid public key: {e}"))?;
        Ok(Self {
            secret,
            public,
            server_name: server_name.to_owned(),
        })
    }

    /// Issues an access token for a local user.
    pub fn issue_access(&self, user_id: Snowflake) -> Result<String> {
        let mut claims =
            Claims::new_expires_in(&ACCESS_TOKEN_TTL).map_err(|e| anyhow!("claims: {e}"))?;
        claims
            .issuer(&self.server_name)
            .and_then(|()| claims.audience(&self.server_name))
            .and_then(|()| claims.subject(&user_id.to_string()))
            .map_err(|e| anyhow!("claims: {e}"))?;
        self.sign(&claims, ACCESS_PURPOSE)
    }

    /// Issues an access token bound to a session (refresh token family), so
    /// revoking the session also rejects its access tokens.
    pub fn issue_session_access(&self, user_id: Snowflake, session: Snowflake) -> Result<String> {
        let mut claims =
            Claims::new_expires_in(&ACCESS_TOKEN_TTL).map_err(|e| anyhow!("claims: {e}"))?;
        claims
            .issuer(&self.server_name)
            .and_then(|()| claims.audience(&self.server_name))
            .and_then(|()| claims.subject(&user_id.to_string()))
            .and_then(|()| claims.add_additional("sid", session.to_string()))
            .map_err(|e| anyhow!("claims: {e}"))?;
        self.sign(&claims, ACCESS_PURPOSE)
    }

    /// Verifies an access token and returns its user and session.
    pub fn verify_access_claims(&self, token: &str) -> Option<AccessClaims> {
        let untrusted = UntrustedToken::<Public, V4>::try_from(token).ok()?;
        let mut rules = ClaimsValidationRules::new();
        rules.validate_issuer_with(&self.server_name);
        rules.validate_audience_with(&self.server_name);
        let claims = verify_claims(&self.public, &untrusted, &rules, ACCESS_PURPOSE)?;
        let user_id = claims.get_claim("sub")?.as_str()?.parse().ok()?;
        let session_id = claims
            .get_claim("sid")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse().ok());
        Some(AccessClaims {
            user_id,
            session_id,
        })
    }

    /// Issues a media token for one attachment, bound to the caller's
    /// session (if any) so revoking it also ends streaming.
    pub fn issue_media(
        &self,
        user_id: Snowflake,
        session: Option<Snowflake>,
        attachment: Snowflake,
    ) -> Result<String> {
        let mut claims =
            Claims::new_expires_in(&MEDIA_TOKEN_TTL).map_err(|e| anyhow!("claims: {e}"))?;
        claims
            .issuer(&self.server_name)
            .and_then(|()| claims.audience(&self.server_name))
            .and_then(|()| claims.subject(&user_id.to_string()))
            .and_then(|()| claims.add_additional("att", attachment.to_string()))
            .map_err(|e| anyhow!("claims: {e}"))?;
        if let Some(sid) = session {
            claims
                .add_additional("sid", sid.to_string())
                .map_err(|e| anyhow!("claims: {e}"))?;
        }
        self.sign(&claims, MEDIA_PURPOSE)
    }

    /// Verifies a media token for `attachment`.
    pub fn verify_media(&self, token: &str, attachment: Snowflake) -> Option<AccessClaims> {
        let untrusted = UntrustedToken::<Public, V4>::try_from(token).ok()?;
        let mut rules = ClaimsValidationRules::new();
        rules.validate_issuer_with(&self.server_name);
        rules.validate_audience_with(&self.server_name);
        let claims = verify_claims(&self.public, &untrusted, &rules, MEDIA_PURPOSE)?;
        let att: Snowflake = claims.get_claim("att")?.as_str()?.parse().ok()?;
        if att != attachment {
            return None;
        }
        Some(AccessClaims {
            user_id: claims.get_claim("sub")?.as_str()?.parse().ok()?,
            session_id: claims
                .get_claim("sid")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse().ok()),
        })
    }

    /// Signs arbitrary claims for another token purpose (e.g. federation).
    pub(crate) fn sign(&self, claims: &Claims, purpose: &[u8]) -> Result<String> {
        claims
            .to_string()
            .and_then(|message| PublicToken::sign(&self.secret, &message, None, Some(purpose)))
            .map_err(|e| anyhow!("signing failed: {e}"))
    }

    /// Verifies an access token and returns the user id, or `None`.
    pub fn verify_access(&self, token: &str) -> Option<Snowflake> {
        let untrusted = UntrustedToken::<Public, V4>::try_from(token).ok()?;
        let mut rules = ClaimsValidationRules::new();
        rules.validate_issuer_with(&self.server_name);
        rules.validate_audience_with(&self.server_name);
        let claims = verify_claims(&self.public, &untrusted, &rules, ACCESS_PURPOSE)?;
        claims.get_claim("sub")?.as_str()?.parse().ok()
    }
}

/// Verifies a token's signature and purpose, then its claims (including the
/// expiry). Rookla's tokens are PASETO v4 on the wire, so this names the
/// version instead of using the `pasetors::public` default, which moves on.
pub(crate) fn verify_claims(
    key: &AsymmetricPublicKey<V4>,
    token: &UntrustedToken<Public, V4>,
    rules: &ClaimsValidationRules,
    purpose: &[u8],
) -> Option<Claims> {
    let trusted = PublicToken::verify(key, token, None, Some(purpose)).ok()?;
    let claims = Claims::from_string(trusted.payload()).ok()?;
    rules.validate_claims(&claims).ok()?;
    Some(claims)
}

/// Verified contents of an access token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessClaims {
    pub user_id: Snowflake,
    /// Refresh token family the token was issued for.
    pub session_id: Option<Snowflake>,
}

/// A new random refresh token and the hash to store for it.
pub fn new_refresh_token() -> Result<(String, Vec<u8>)> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow!("rng failed: {e}"))?;
    let token = URL_SAFE_NO_PAD.encode(bytes);
    let hash = hash_refresh_token(&token);
    Ok((token, hash))
}

pub fn hash_refresh_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::ServerKey;

    fn service(name: &str) -> TokenService {
        TokenService::new(&ServerKey::generate().unwrap(), name).unwrap()
    }

    #[test]
    fn roundtrip() {
        let svc = service("a.example");
        let token = svc.issue_access(Snowflake(42)).unwrap();
        assert!(token.starts_with("v4.public."));
        assert_eq!(svc.verify_access(&token), Some(Snowflake(42)));
    }

    #[test]
    fn rejects_foreign_and_garbage_tokens() {
        let a = service("a.example");
        let b = service("b.example");
        let token = a.issue_access(Snowflake(1)).unwrap();
        assert_eq!(b.verify_access(&token), None);
        assert_eq!(a.verify_access("v4.public.garbage"), None);
        assert_eq!(a.verify_access(""), None);
    }

    #[test]
    fn rejects_expired_tokens_and_other_purposes() {
        let svc = service("a.example");
        let sign = |claims: &Claims, purpose| svc.sign(claims, purpose).unwrap();
        let mut claims = Claims::new_expires_in(&ACCESS_TOKEN_TTL).unwrap();
        claims.issuer("a.example").unwrap();
        claims.audience("a.example").unwrap();
        claims.subject("42").unwrap();
        let valid = sign(&claims, ACCESS_PURPOSE);
        assert_eq!(svc.verify_access(&valid), Some(Snowflake(42)));
        assert_eq!(svc.verify_access(&sign(&claims, MEDIA_PURPOSE)), None);

        for claim in ["iat", "nbf"] {
            claims.remove_claim(claim);
        }
        claims.issued_at("2020-01-01T00:00:00Z").unwrap();
        claims.not_before("2020-01-01T00:00:00Z").unwrap();
        claims.expiration("2020-01-01T00:15:00Z").unwrap();
        assert_eq!(svc.verify_access(&sign(&claims, ACCESS_PURPOSE)), None);
        // A token without an expiry must not count as valid forever.
        claims.non_expiring();
        assert_eq!(svc.verify_access(&sign(&claims, ACCESS_PURPOSE)), None);
    }

    #[test]
    fn session_claim_roundtrip() {
        let svc = service("a.example");
        let token = svc
            .issue_session_access(Snowflake(7), Snowflake(99))
            .unwrap();
        let claims = svc.verify_access_claims(&token).unwrap();
        assert_eq!(claims.user_id, Snowflake(7));
        assert_eq!(claims.session_id, Some(Snowflake(99)));
        assert_eq!(svc.verify_access(&token), Some(Snowflake(7)));
    }

    #[test]
    fn refresh_tokens_are_unique() {
        let (t1, h1) = new_refresh_token().unwrap();
        let (t2, _) = new_refresh_token().unwrap();
        assert_ne!(t1, t2);
        assert_eq!(hash_refresh_token(&t1), h1);
    }
}
