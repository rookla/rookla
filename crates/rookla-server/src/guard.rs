//! Session guard: suspensions, revoked sessions and gateway connection slots.
//!
//! Access tokens are stateless, so revocation needs a fast side channel:
//! - suspended users are kept in memory (loaded from the database on start),
//! - revoked sessions (refresh token families) are remembered until every
//!   access and media token issued for them has expired (and stored in
//!   `revoked_sessions`, so a restart doesn't forget them),
//! - [`Control`] signals tell gateway connections to close.
//!
//! This state is per process. A multi-node deployment must propagate it
//! through the shared event bus (planned together with the NATS bus).

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use rookla_proto::Snowflake;
use tokio::sync::broadcast;

use crate::auth::tokens::{ACCESS_TOKEN_TTL, MEDIA_TOKEN_TTL};

/// How long a revoked session is remembered: until every token that
/// carries it (access and media tokens) has expired.
const REVOKED_FOR: Duration = if MEDIA_TOKEN_TTL.as_secs() > ACCESS_TOKEN_TTL.as_secs() {
    MEDIA_TOKEN_TTL
} else {
    ACCESS_TOKEN_TTL
};

/// Signals for live gateway connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// Close connections of one session (logout, token theft detection).
    RevokeSession { user: Snowflake, session: Snowflake },
    /// Close all connections of a user, optionally except one session
    /// (password change keeps the current session).
    RevokeUser {
        user: Snowflake,
        except: Option<Snowflake>,
    },
    /// Close all connections of a user with RESYNC: their view changed in a
    /// way the event that would have told them couldn't be built for.
    Resync { user: Snowflake },
}

pub struct Guard {
    suspended: RwLock<HashSet<Snowflake>>,
    revoked: Mutex<HashMap<Snowflake, Instant>>,
    gateway: Arc<Mutex<HashMap<Snowflake, u32>>>,
    /// Addresses each user signed in from or refreshed a session on, the
    /// latest last.
    addresses: Mutex<HashMap<Snowflake, Vec<IpAddr>>>,
    control: broadcast::Sender<Control>,
}

/// Addresses remembered per user, and users with remembered addresses.
const ADDRESSES_PER_USER: usize = 8;
const ADDRESS_USERS_MAX: usize = 200_000;

impl Default for Guard {
    fn default() -> Self {
        Self::new()
    }
}

impl Guard {
    pub fn new() -> Self {
        let (control, _) = broadcast::channel(256);
        Self {
            suspended: RwLock::default(),
            revoked: Mutex::default(),
            gateway: Arc::default(),
            addresses: Mutex::default(),
            control,
        }
    }

    /// Whether a token for `user` and `session` may still be used.
    pub fn is_allowed(&self, user: Snowflake, session: Option<Snowflake>) -> bool {
        if self
            .suspended
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&user)
        {
            return false;
        }
        match session {
            Some(session) => {
                let mut revoked = self.revoked.lock().unwrap_or_else(|e| e.into_inner());
                let now = Instant::now();
                revoked.retain(|_, until| *until > now);
                !revoked.contains_key(&session)
            }
            None => true,
        }
    }

    pub fn is_suspended(&self, user: Snowflake) -> bool {
        self.suspended
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&user)
    }

    pub fn set_suspended(&self, user: Snowflake, suspended: bool) {
        let mut set = self.suspended.write().unwrap_or_else(|e| e.into_inner());
        if suspended {
            set.insert(user);
        } else {
            set.remove(&user);
        }
        drop(set);
        if suspended {
            let _ = self
                .control
                .send(Control::RevokeUser { user, except: None });
        }
    }

    /// Remembers that the user has a session at this address, so attempts
    /// from elsewhere can't use up their sign-in attempts there. Only in
    /// memory: after a restart, the refreshes of open apps bring it back.
    pub fn remember_address(&self, user: Snowflake, ip: IpAddr) {
        let mut all = self.addresses.lock().unwrap_or_else(|e| e.into_inner());
        if all.len() >= ADDRESS_USERS_MAX && !all.contains_key(&user) {
            return;
        }
        let known = all.entry(user).or_default();
        known.retain(|a| *a != ip);
        if known.len() >= ADDRESSES_PER_USER {
            known.remove(0);
        }
        known.push(ip);
    }

    pub fn knows_address(&self, user: Snowflake, ip: IpAddr) -> bool {
        self.addresses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&user)
            .is_some_and(|known| known.contains(&ip))
    }

    pub fn load_suspended(&self, users: impl IntoIterator<Item = Snowflake>) {
        self.suspended
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .extend(users);
    }

    /// Rejects the session's access tokens and closes its connections.
    pub fn revoke_session(&self, user: Snowflake, session: Snowflake) {
        self.remember_revoked([session]);
        let _ = self.control.send(Control::RevokeSession { user, session });
    }

    /// Rejects the given sessions of a user and closes all of the user's
    /// connections except those of `except`.
    pub fn revoke_sessions(
        &self,
        user: Snowflake,
        sessions: impl IntoIterator<Item = Snowflake>,
        except: Option<Snowflake>,
    ) {
        self.remember_revoked(sessions.into_iter().filter(|s| Some(*s) != except));
        let _ = self.control.send(Control::RevokeUser { user, except });
    }

    /// Restores revocations persisted by [`persist_revoked`] (on start),
    /// each with the time it still has to run.
    pub fn load_revoked(&self, sessions: impl IntoIterator<Item = (Snowflake, Duration)>) {
        let now = Instant::now();
        let mut revoked = self.revoked.lock().unwrap_or_else(|e| e.into_inner());
        for (s, left) in sessions {
            revoked.insert(s, now + left.min(REVOKED_FOR));
        }
    }

    fn remember_revoked(&self, sessions: impl IntoIterator<Item = Snowflake>) {
        let until = Instant::now() + REVOKED_FOR;
        let mut revoked = self.revoked.lock().unwrap_or_else(|e| e.into_inner());
        for s in sessions {
            revoked.insert(s, until);
        }
    }

    /// Makes the user's gateway connections reconnect for a fresh READY.
    pub fn resync_user(&self, user: Snowflake) {
        let _ = self.control.send(Control::Resync { user });
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Control> {
        self.control.subscribe()
    }

    /// Users with at least one open gateway connection (used for `@here`).
    pub fn connected_users(&self) -> Vec<Snowflake> {
        let counts = self.gateway.lock().unwrap_or_else(|e| e.into_inner());
        counts.keys().copied().collect()
    }

    /// Reserves a gateway connection slot, or `None` if the user already has
    /// `max` connections. The slot is released when dropped.
    pub fn acquire_gateway(&self, user: Snowflake, max: u32) -> Option<GatewaySlot> {
        let mut counts = self.gateway.lock().unwrap_or_else(|e| e.into_inner());
        let count = counts.entry(user).or_insert(0);
        if *count >= max {
            return None;
        }
        *count += 1;
        Some(GatewaySlot {
            user,
            counts: Arc::clone(&self.gateway),
        })
    }
}

/// Stores revoked sessions so a restart doesn't make their tokens valid
/// again. Runs in the transaction that deletes their refresh tokens; the
/// in-memory side follows with [`Guard::revoke_session`] or
/// [`Guard::revoke_sessions`] after the commit.
pub async fn persist_revoked(conn: &mut sqlx::PgConnection, sessions: &[i64]) -> sqlx::Result<()> {
    if sessions.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO revoked_sessions (session_id, expires_at)
         SELECT unnest($1::bigint[]), now() + make_interval(secs => $2)
         ON CONFLICT (session_id) DO UPDATE SET expires_at = EXCLUDED.expires_at",
    )
    .bind(sessions)
    .bind(REVOKED_FOR.as_secs_f64())
    .execute(conn)
    .await?;
    Ok(())
}

/// Revocations that are still running, with the time they have left.
pub async fn load_persisted_revoked(db: &sqlx::PgPool) -> sqlx::Result<Vec<(Snowflake, Duration)>> {
    let rows: Vec<(i64, f64)> = sqlx::query_as(
        "SELECT session_id, EXTRACT(EPOCH FROM expires_at - now())::float8
         FROM revoked_sessions WHERE expires_at > now()",
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(s, left)| (crate::state::sf(s), Duration::from_secs_f64(left.max(0.0))))
        .collect())
}

pub struct GatewaySlot {
    user: Snowflake,
    counts: Arc<Mutex<HashMap<Snowflake, u32>>>,
}

impl Drop for GatewaySlot {
    fn drop(&mut self) {
        let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = counts.get_mut(&self.user) {
            *count -= 1;
            if *count == 0 {
                counts.remove(&self.user);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suspension_and_revocation() {
        let guard = Guard::new();
        let mut rx = guard.subscribe();
        let (u, s1, s2) = (Snowflake(1), Snowflake(10), Snowflake(11));
        assert!(guard.is_allowed(u, Some(s1)));

        guard.revoke_session(u, s1);
        assert!(!guard.is_allowed(u, Some(s1)));
        assert!(guard.is_allowed(u, Some(s2)));
        assert_eq!(
            rx.try_recv().unwrap(),
            Control::RevokeSession {
                user: u,
                session: s1
            }
        );

        guard.set_suspended(u, true);
        assert!(!guard.is_allowed(u, Some(s2)));
        assert!(!guard.is_allowed(u, None));
        guard.set_suspended(u, false);
        assert!(guard.is_allowed(u, Some(s2)));
    }

    #[test]
    fn revocation_outlives_media_tokens() {
        assert!(REVOKED_FOR >= MEDIA_TOKEN_TTL);
        assert!(REVOKED_FOR >= ACCESS_TOKEN_TTL);
    }

    #[test]
    fn gateway_slots_are_released() {
        let guard = Guard::new();
        let u = Snowflake(1);
        let a = guard.acquire_gateway(u, 2).unwrap();
        let _b = guard.acquire_gateway(u, 2).unwrap();
        assert!(guard.acquire_gateway(u, 2).is_none());
        drop(a);
        assert!(guard.acquire_gateway(u, 2).is_some());
    }
}
