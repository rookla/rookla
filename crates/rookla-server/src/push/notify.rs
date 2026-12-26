//! Who gets a push, decided by the server hosting the channel.
//!
//! Mirrors the client's notification rules (`client/src/store/notifications.ts`):
//! the channel's level, else the guild's, else the default (DMs: all
//! messages, guilds: mentions only); muted or "nothing" means no push.
//! Encrypted guild messages can't be checked for mentions here, so they
//! only reach members whose level is "all". Recipients of this server are
//! pushed directly; for everyone else a [`PushNotice`] goes to their home
//! server, which applies its own operator's choice, Do Not Disturb and the
//! user's block list.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use rookla_proto::api::Message;
use rookla_proto::e2ee::EncryptedKind;
use rookla_proto::federation::Empty;
use rookla_proto::gateway::ServerEvent;
use rookla_proto::push::{
    PushAuthor, PushEvent, PushNotice, PushNotification, PUSH_BODY_MAX, PUSH_NOTICE_MAX_USERS,
};
use rookla_proto::{Snowflake, UserId};

use crate::api::read_states::parse_mentions;
use crate::api::ChannelAccess;
use crate::error::ApiResult;
use crate::events::Topic;
use crate::state::{db_id, sf, AppState};

/// Shortens a body to [`PUSH_BODY_MAX`] characters.
pub fn shorten(body: &str) -> String {
    let body = body.trim();
    if body.chars().count() <= PUSH_BODY_MAX {
        return body.to_owned();
    }
    let mut short: String = body.chars().take(PUSH_BODY_MAX - 1).collect();
    short.push('…');
    short
}

/// Effective notification preferences of one user for one channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    All,
    Mentions,
    Nothing,
}

fn level_from_db(level: Option<i16>) -> Option<Level> {
    match level? {
        0 => Some(Level::All),
        1 => Some(Level::Mentions),
        2 => Some(Level::Nothing),
        _ => None,
    }
}

/// Whether a user is notified, given their channel and guild settings.
fn wants(
    channel: (Option<i16>, bool),
    guild: (Option<i16>, bool),
    default: Level,
    mentioned: bool,
) -> bool {
    if channel.1 || guild.1 {
        return false;
    }
    let level = level_from_db(channel.0)
        .or_else(|| level_from_db(guild.0))
        .unwrap_or(default);
    match level {
        Level::All => true,
        Level::Mentions => mentioned,
        Level::Nothing => false,
    }
}

/// Where a message was sent.
#[derive(Debug, Clone)]
enum Target {
    Guild(Snowflake),
    Dm(Vec<Snowflake>),
}

/// Pushes a new message to everyone who wants to know, in the background.
pub fn message_created(state: &Arc<AppState>, access: &ChannelAccess, message: &Message) {
    if message
        .encrypted
        .as_ref()
        .is_some_and(|e| e.kind == EncryptedKind::Commit || e.edit)
    {
        return;
    }
    let target = match access {
        ChannelAccess::Guild { guild_id, .. } => Target::Guild(*guild_id),
        ChannelAccess::Dm { participants } => Target::Dm(participants.clone()),
    };
    let state = state.clone();
    let message = message.clone();
    tokio::spawn(async move {
        if let Err(e) = notify_message(&state, target, &message).await {
            tracing::warn!(code = e.code, "push notification failed");
        }
    });
}

async fn notify_message(state: &AppState, target: Target, message: &Message) -> ApiResult<()> {
    let author = message.author.id;
    let channel = db_id(message.channel_id);
    let encrypted = message.encrypted.is_some();
    // (user, mentioned) of everyone to notify.
    let recipients: Vec<(i64, bool)> = match &target {
        Target::Dm(participants) => {
            let others: Vec<i64> = participants
                .iter()
                .filter(|p| **p != author)
                .map(|p| db_id(*p))
                .collect();
            let mentioned = if encrypted {
                Vec::new()
            } else {
                parse_mentions(&message.content).users
            };
            let rows: Vec<(i64, Option<i16>, Option<bool>)> = sqlx::query_as(
                "SELECT u, s.level, s.muted FROM unnest($1::BIGINT[]) AS u
                 LEFT JOIN notification_settings s ON s.user_id = u AND s.target_id = $2",
            )
            .bind(&others)
            .bind(channel)
            .fetch_all(&state.db)
            .await?;
            rows.into_iter()
                .filter_map(|(user, level, muted)| {
                    let m = mentioned.contains(&user);
                    wants(
                        (level, muted.unwrap_or(false)),
                        (None, false),
                        Level::All,
                        m,
                    )
                    .then_some((user, m))
                })
                .collect()
        }
        Target::Guild(guild_id) => {
            let guild = db_id(*guild_id);
            // Mentioned members (recorded when the message was stored) and
            // members who want every message of this channel or guild.
            type Row = (
                i64,
                Vec<i64>,
                bool,
                Option<i16>,
                Option<bool>,
                Option<i16>,
                Option<bool>,
            );
            let rows: Vec<Row> = sqlx::query_as(
                "SELECT m.user_id,
                        COALESCE(array_agg(mr.role_id) FILTER (WHERE mr.role_id IS NOT NULL), '{}'),
                        EXISTS (SELECT 1 FROM message_mentions mm
                                WHERE mm.message_id = $1 AND mm.user_id = m.user_id),
                        cs.level, cs.muted, gs.level, gs.muted
                 FROM members m
                 LEFT JOIN member_roles mr ON mr.guild_id = m.guild_id AND mr.user_id = m.user_id
                 LEFT JOIN notification_settings cs ON cs.user_id = m.user_id AND cs.target_id = $2
                 LEFT JOIN notification_settings gs ON gs.user_id = m.user_id AND gs.target_id = $3
                 WHERE m.guild_id = $3 AND m.user_id <> $4
                   AND m.user_id IN (
                       SELECT user_id FROM message_mentions WHERE message_id = $1
                       UNION
                       SELECT user_id FROM notification_settings
                       WHERE target_id IN ($2, $3) AND level = 0)
                 GROUP BY m.user_id, cs.level, cs.muted, gs.level, gs.muted",
            )
            .bind(db_id(message.id))
            .bind(channel)
            .bind(guild)
            .bind(db_id(author))
            .fetch_all(&state.db)
            .await?;
            if rows.is_empty() {
                return Ok(());
            }
            let snapshot = crate::api::perms::GuildSnapshot::load(&state.db, *guild_id).await?;
            rows.into_iter()
                .filter_map(|(user, roles, mentioned, cl, cm, gl, gm)| {
                    let notify = wants(
                        (cl, cm.unwrap_or(false)),
                        (gl, gm.unwrap_or(false)),
                        Level::Mentions,
                        mentioned,
                    );
                    (notify && snapshot.can_view(channel, sf(user), roles))
                        .then_some((user, mentioned))
                })
                .collect()
        }
    };
    if recipients.is_empty() {
        return Ok(());
    }

    let (channel_name, guild_name): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT c.name, g.name FROM channels c LEFT JOIN guilds g ON g.id = c.guild_id
         WHERE c.id = $1",
    )
    .bind(channel)
    .fetch_optional(&state.db)
    .await?
    .unwrap_or_default();
    let guild_id = match target {
        Target::Guild(id) => Some(id),
        Target::Dm(_) => None,
    };
    let body = if encrypted {
        None
    } else {
        Some(readable_body(state, guild_id, message.channel_id, &message.content).await?)
            .filter(|b| !b.is_empty())
    };
    let base = PushNotification {
        event: PushEvent::Message,
        server: state.config.server_name.clone(),
        channel_id: message.channel_id,
        message_id: Some(message.id),
        guild_id,
        guild_name,
        channel_name: channel_name.filter(|_| guild_id.is_some()),
        author: PushAuthor {
            id: message.author.handle.clone(),
            display_name: message.author.display_name.clone(),
        },
        body,
        encrypted,
        mention: false,
    };
    let (mentioned, rest): (Vec<_>, Vec<_>) = recipients.into_iter().partition(|(_, m)| *m);
    for (group, mention) in [(mentioned, true), (rest, false)] {
        if group.is_empty() {
            continue;
        }
        let users: Vec<i64> = group.into_iter().map(|(u, _)| u).collect();
        let n = PushNotification {
            mention,
            ..base.clone()
        };
        send(state, &users, &n).await?;
    }
    Ok(())
}

/// Someone started a call in a DM: rings the other participants' devices.
pub fn call_started(state: &Arc<AppState>, channel_id: Snowflake, caller: Snowflake) {
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(e) = notify_call(&state, channel_id, caller).await {
            tracing::warn!(code = e.code, "call push failed");
        }
    });
}

async fn notify_call(state: &AppState, channel_id: Snowflake, caller: Snowflake) -> ApiResult<()> {
    let rows: Vec<(i64, Option<i16>, Option<bool>)> = sqlx::query_as(
        "SELECT p.user_id, s.level, s.muted FROM dm_participants p
         LEFT JOIN notification_settings s ON s.user_id = p.user_id AND s.target_id = p.channel_id
         WHERE p.channel_id = $1 AND p.user_id <> $2",
    )
    .bind(db_id(channel_id))
    .bind(db_id(caller))
    .fetch_all(&state.db)
    .await?;
    let users: Vec<i64> = rows
        .into_iter()
        .filter(|(_, level, muted)| {
            !muted.unwrap_or(false) && level_from_db(*level) != Some(Level::Nothing)
        })
        .map(|(u, _, _)| u)
        .collect();
    if users.is_empty() {
        return Ok(());
    }
    let caller = crate::api::load_user(state, caller).await?;
    let n = PushNotification {
        event: PushEvent::Call,
        server: state.config.server_name.clone(),
        channel_id,
        message_id: None,
        guild_id: None,
        guild_name: None,
        channel_name: None,
        author: PushAuthor {
            id: caller.handle,
            display_name: caller.display_name,
        },
        body: None,
        encrypted: false,
        mention: false,
    };
    send(state, &users, &n).await
}

/// Pushes to local users directly and asks the home servers of the others.
async fn send(state: &AppState, users: &[i64], n: &PushNotification) -> ApiResult<()> {
    let rows: Vec<(i64, String, Option<String>)> = sqlx::query_as(
        "SELECT id, username, home_server FROM users WHERE id = ANY($1) AND deleted_at IS NULL",
    )
    .bind(users)
    .fetch_all(&state.db)
    .await?;
    let mut local = Vec::new();
    let mut remote: BTreeMap<String, Vec<UserId>> = BTreeMap::new();
    let mut ids: HashMap<UserId, Snowflake> = HashMap::new();
    for (id, username, home) in rows {
        match home {
            None => local.push(sf(id)),
            Some(server) => {
                if let Ok(handle) = UserId::new(&username, &server) {
                    ids.insert(handle.clone(), sf(id));
                    remote.entry(server).or_default().push(handle);
                }
            }
        }
    }
    let ids = &ids;
    let notices = remote.into_iter().flat_map(|(server, handles)| {
        handles
            .chunks(PUSH_NOTICE_MAX_USERS)
            .map(|chunk| {
                (
                    server.clone(),
                    PushNotice {
                        users: chunk.to_vec(),
                        notification: n.clone(),
                    },
                )
            })
            .collect::<Vec<_>>()
    });
    let forwards = notices.map(|(server, notice)| async move {
        if let Err(e) =
            crate::federation::s2s::post::<_, Empty>(state, &server, "/s2s/push", &notice).await
        {
            tracing::debug!(%server, code = e.code, "push notice not delivered");
            // Their clients connected here would wait for a push that
            // doesn't come: they notify themselves instead.
            for user in notice.users.iter().filter_map(|h| ids.get(h)) {
                state.bus.publish(
                    Topic::User(*user),
                    ServerEvent::PushUndelivered {
                        event: notice.notification.event,
                        channel_id: notice.notification.channel_id,
                        message_id: notice.notification.message_id,
                    },
                );
            }
        }
    });
    tokio::join!(
        super::deliver(state, &local, n),
        futures_util::future::join_all(forwards)
    );
    Ok(())
}

/// The message as people read it: mentions become `@name` (markdown stays
/// as typed), but only for people who are in the guild or DM. Shortened to
/// [`PUSH_BODY_MAX`].
async fn readable_body(
    state: &AppState,
    guild_id: Option<Snowflake>,
    channel_id: Snowflake,
    content: &str,
) -> ApiResult<String> {
    let parsed = parse_mentions(content);
    let mut text = content.to_owned();
    if !parsed.users.is_empty() {
        let names: Vec<(i64, String)> = sqlx::query_as(
            "SELECT id, display_name FROM users u WHERE id = ANY($1)
               AND (EXISTS (SELECT 1 FROM members m WHERE m.guild_id = $2 AND m.user_id = u.id)
                    OR EXISTS (SELECT 1 FROM dm_participants p
                               WHERE p.channel_id = $3 AND p.user_id = u.id))",
        )
        .bind(&parsed.users)
        .bind(guild_id.map(db_id))
        .bind(db_id(channel_id))
        .fetch_all(&state.db)
        .await?;
        for (id, name) in names {
            text = text.replace(&format!("<@{id}>"), &format!("@{name}"));
        }
    }
    if let (Some(guild), false) = (guild_id, parsed.roles.is_empty()) {
        let names: Vec<(i64, String)> =
            sqlx::query_as("SELECT id, name FROM roles WHERE guild_id = $1 AND id = ANY($2)")
                .bind(db_id(guild))
                .bind(&parsed.roles)
                .fetch_all(&state.db)
                .await?;
        for (id, name) in names {
            text = text.replace(&format!("<@&{id}>"), &format!("@{name}"));
        }
    }
    Ok(shorten(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_the_client_rules() {
        let none = (None, false);
        // Defaults: DMs everything, guilds only mentions.
        assert!(wants(none, none, Level::All, false));
        assert!(!wants(none, none, Level::Mentions, false));
        assert!(wants(none, none, Level::Mentions, true));
        // The channel level beats the guild level.
        assert!(wants(
            (Some(0), false),
            (Some(2), false),
            Level::Mentions,
            false
        ));
        assert!(!wants(
            (Some(2), false),
            (Some(0), false),
            Level::Mentions,
            true
        ));
        // The guild level applies when the channel has none.
        assert!(wants(none, (Some(0), false), Level::Mentions, false));
        // Muting either silences everything.
        assert!(!wants((Some(0), true), none, Level::All, true));
        assert!(!wants(none, (None, true), Level::All, true));
    }

    #[test]
    fn shortens_long_bodies() {
        assert_eq!(shorten("  hi  "), "hi");
        let long = "x".repeat(PUSH_BODY_MAX + 10);
        let short = shorten(&long);
        assert_eq!(short.chars().count(), PUSH_BODY_MAX);
        assert!(short.ends_with('…'));
    }
}
