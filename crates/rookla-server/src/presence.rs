//! Online status of users, tracked per gateway connection.
//!
//! Like the event bus this is per process; a cluster would need shared
//! state (see ARCHITECTURE.md). Users of other servers count as online
//! here while they hold a gateway connection to this server.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rookla_proto::gateway::{Presence, PresenceStatus, ServerEvent};
use rookla_proto::Snowflake;

use crate::events::Topic;
use crate::state::{db_id, sf, AppState};

/// Statuses of all connections, per user.
#[derive(Default)]
pub struct PresenceTracker {
    users: Mutex<HashMap<Snowflake, HashMap<u64, PresenceStatus>>>,
    next: AtomicU64,
}

/// What others see, given the statuses of a user's connections.
pub fn combine<'a>(statuses: impl IntoIterator<Item = &'a PresenceStatus>) -> PresenceStatus {
    let mut best = PresenceStatus::Offline;
    for s in statuses {
        let rank = |s: PresenceStatus| match s {
            PresenceStatus::Dnd => 3,
            PresenceStatus::Online => 2,
            PresenceStatus::Idle => 1,
            PresenceStatus::Invisible | PresenceStatus::Offline => 0,
        };
        if rank(*s) > rank(best) {
            best = *s;
        }
    }
    best
}

impl PresenceTracker {
    /// The visible status of a user.
    pub fn status(&self, user: Snowflake) -> PresenceStatus {
        let users = self.users.lock().unwrap_or_else(|e| e.into_inner());
        users
            .get(&user)
            .map_or(PresenceStatus::Offline, |c| combine(c.values()))
    }

    /// Runs `f` with the user's visible status, which can't change meanwhile.
    fn with_status(&self, user: Snowflake, f: impl FnOnce(PresenceStatus)) {
        let users = self.users.lock().unwrap_or_else(|e| e.into_inner());
        f(users
            .get(&user)
            .map_or(PresenceStatus::Offline, |c| combine(c.values())));
    }

    /// Everyone who is not offline (or invisible).
    pub fn visible(&self) -> HashMap<Snowflake, PresenceStatus> {
        let users = self.users.lock().unwrap_or_else(|e| e.into_inner());
        users
            .iter()
            .map(|(u, c)| (*u, combine(c.values())))
            .filter(|(_, s)| *s != PresenceStatus::Offline)
            .collect()
    }

    /// Sets (or with `None` removes) one connection's status. Returns the
    /// user's new visible status if it changed.
    fn set(
        &self,
        user: Snowflake,
        conn: u64,
        status: Option<PresenceStatus>,
    ) -> Option<PresenceStatus> {
        let mut users = self.users.lock().unwrap_or_else(|e| e.into_inner());
        let conns = users.entry(user).or_default();
        let before = combine(conns.values());
        match status {
            Some(s) => {
                conns.insert(conn, s);
            }
            None => {
                conns.remove(&conn);
            }
        }
        let after = combine(conns.values());
        if conns.is_empty() {
            users.remove(&user);
        }
        (before != after).then_some(after)
    }
}

/// Normalizes a status sent by a client.
fn requested(status: PresenceStatus) -> PresenceStatus {
    match status {
        PresenceStatus::Offline => PresenceStatus::Invisible,
        s => s,
    }
}

/// Tells everyone who can see the user about a new status: their guilds,
/// their DM partners and the user's own connections. It is the status at the
/// time of sending, so of several changes at once the last one stays.
pub async fn publish(state: &AppState, user: Snowflake) {
    let lost = |err: sqlx::Error| {
        tracing::warn!(error = %err, %user, "could not announce a status to everyone");
        Vec::new()
    };
    let guilds: Vec<i64> = sqlx::query_scalar("SELECT guild_id FROM members WHERE user_id = $1")
        .bind(db_id(user))
        .fetch_all(&state.db)
        .await
        .unwrap_or_else(lost);
    let partners: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT p2.user_id FROM dm_participants p1
         JOIN dm_participants p2 ON p2.channel_id = p1.channel_id AND p2.user_id <> p1.user_id
         WHERE p1.user_id = $1",
    )
    .bind(db_id(user))
    .fetch_all(&state.db)
    .await
    .unwrap_or_else(lost);
    state.presence.with_status(user, |status| {
        let event = ServerEvent::PresenceUpdate(Presence {
            user_id: user,
            status,
        });
        for g in guilds {
            state.bus.publish(Topic::Guild(sf(g)), event.clone());
        }
        for p in partners {
            state.bus.publish(Topic::User(sf(p)), event.clone());
        }
        state.bus.publish(Topic::User(user), event);
    });
}

/// One gateway connection's presence; removed again when dropped.
pub struct PresenceHandle {
    state: Arc<AppState>,
    user: Snowflake,
    conn: u64,
}

impl PresenceHandle {
    pub async fn connect(state: Arc<AppState>, user: Snowflake, status: PresenceStatus) -> Self {
        let conn = state.presence.next.fetch_add(1, Ordering::Relaxed);
        let changed = state.presence.set(user, conn, Some(requested(status)));
        // Built first: if the connection ends meanwhile, it is removed again.
        let handle = Self { state, user, conn };
        if changed.is_some() {
            publish(&handle.state, user).await;
        }
        handle
    }

    pub async fn update(&self, status: PresenceStatus) {
        if self
            .state
            .presence
            .set(self.user, self.conn, Some(requested(status)))
            .is_some()
        {
            publish(&self.state, self.user).await;
        }
    }
}

impl Drop for PresenceHandle {
    fn drop(&mut self) {
        if self
            .state
            .presence
            .set(self.user, self.conn, None)
            .is_some()
        {
            let state = Arc::clone(&self.state);
            let user = self.user;
            tokio::spawn(async move { publish(&state, user).await });
        }
    }
}

/// Visible statuses of the given users (others are offline).
pub fn of_users(state: &AppState, users: &[i64]) -> Vec<Presence> {
    let visible = state.presence.visible();
    users
        .iter()
        .filter_map(|u| {
            visible.get(&sf(*u)).map(|s| Presence {
                user_id: sf(*u),
                status: *s,
            })
        })
        .collect()
}

/// Members of a guild who are not offline.
pub async fn guild_presences(
    state: &AppState,
    guild_id: Snowflake,
) -> crate::error::ApiResult<Vec<Presence>> {
    let online: Vec<i64> = state.presence.visible().keys().map(|u| db_id(*u)).collect();
    if online.is_empty() {
        return Ok(Vec::new());
    }
    let members: Vec<i64> =
        sqlx::query_scalar("SELECT user_id FROM members WHERE guild_id = $1 AND user_id = ANY($2)")
            .bind(db_id(guild_id))
            .bind(&online)
            .fetch_all(&state.db)
            .await?;
    Ok(of_users(state, &members))
}

/// DM partners of a user (and the user) who are not offline.
pub async fn dm_presences(
    state: &AppState,
    user: Snowflake,
) -> crate::error::ApiResult<Vec<Presence>> {
    let mut users: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT p2.user_id FROM dm_participants p1
         JOIN dm_participants p2 ON p2.channel_id = p1.channel_id AND p2.user_id <> p1.user_id
         WHERE p1.user_id = $1",
    )
    .bind(db_id(user))
    .fetch_all(&state.db)
    .await?;
    users.push(db_id(user));
    Ok(of_users(state, &users))
}

#[cfg(test)]
mod tests {
    use super::*;
    use PresenceStatus::*;

    #[test]
    fn combines_connections() {
        assert_eq!(combine(&[]), Offline);
        assert_eq!(combine(&[Invisible]), Offline);
        assert_eq!(combine(&[Idle, Invisible]), Idle);
        assert_eq!(combine(&[Idle, Online]), Online);
        assert_eq!(combine(&[Online, Dnd, Idle]), Dnd);
    }

    #[test]
    fn reports_only_changes() {
        let t = PresenceTracker::default();
        let u = Snowflake(1);
        assert_eq!(t.set(u, 1, Some(Online)), Some(Online));
        assert_eq!(t.set(u, 2, Some(Idle)), None);
        assert_eq!(t.set(u, 1, None), Some(Idle));
        assert_eq!(t.set(u, 2, Some(Invisible)), Some(Offline));
        assert_eq!(t.status(u), Offline);
        assert_eq!(t.set(u, 2, None), None);
        assert!(t.users.lock().unwrap().is_empty());
    }
}
