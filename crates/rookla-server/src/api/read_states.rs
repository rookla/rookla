//! Read markers and @mentions.
//!
//! Each user has one read position per channel (`read_states`), kept on the
//! server hosting the channel so all devices agree. Plaintext messages may
//! mention users as `<@id>`; those mentions are recorded in
//! `message_mentions` to count unread mentions per channel. Encrypted
//! messages are opaque to the server and carry no mentions; in DMs every
//! unread message from the other side counts.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{limits, AckRequest, ReadState};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::Snowflake;

use super::{channel_access, ChannelAccess, KIND_DM};
use crate::auth::AuthUser;
use crate::error::ApiResult;
use crate::events::Topic;
use crate::state::{db_id, sf, AppState};

/// User ids mentioned as `<@id>` in `content`, without duplicates, at most
/// [`limits::MENTIONS_MAX`].
pub fn parse_mentions(content: &str) -> Vec<i64> {
    let mut found = BTreeSet::new();
    let mut rest = content;
    while let Some(start) = rest.find("<@") {
        rest = &rest[start + 2..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && rest.as_bytes().get(digits) == Some(&b'>') {
            if let Ok(id) = rest[..digits].parse::<i64>() {
                found.insert(id);
                if found.len() == limits::MENTIONS_MAX {
                    break;
                }
            }
        }
    }
    found.into_iter().collect()
}

/// Records who a plaintext guild message mentions, replacing earlier
/// mentions of the same message (after an edit). Only guild members count
/// and authors never mention themselves. DMs need no records: every
/// message there counts for the other participant.
pub async fn store_mentions(
    state: &AppState,
    access: &ChannelAccess,
    channel_id: Snowflake,
    message_id: Snowflake,
    author: Snowflake,
    content: &str,
) -> ApiResult<()> {
    let ChannelAccess::Guild { guild_id, .. } = access else {
        return Ok(());
    };
    sqlx::query("DELETE FROM message_mentions WHERE message_id = $1")
        .bind(db_id(message_id))
        .execute(&state.db)
        .await?;
    let ids = parse_mentions(content);
    if ids.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO message_mentions (message_id, user_id, channel_id)
         SELECT $1, user_id, $2 FROM members
         WHERE guild_id = $3 AND user_id = ANY($4) AND user_id <> $5
         ON CONFLICT DO NOTHING",
    )
    .bind(db_id(message_id))
    .bind(db_id(channel_id))
    .bind(db_id(*guild_id))
    .bind(&ids)
    .bind(db_id(author))
    .execute(&state.db)
    .await?;
    Ok(())
}

/// Moves the user's read position forward (never back).
pub async fn mark_read(
    state: &AppState,
    user: Snowflake,
    channel_id: Snowflake,
    message_id: Snowflake,
) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO read_states (user_id, channel_id, last_read_id) VALUES ($1, $2, $3)
         ON CONFLICT (user_id, channel_id)
         DO UPDATE SET last_read_id = GREATEST(read_states.last_read_id, EXCLUDED.last_read_id)",
    )
    .bind(db_id(user))
    .bind(db_id(channel_id))
    .bind(db_id(message_id))
    .execute(&state.db)
    .await?;
    Ok(())
}

/// `POST /channels/{id}/ack`: marks the channel read up to a message and
/// tells the user's other sessions.
pub async fn ack(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
    Json(req): Json<AckRequest>,
) -> ApiResult<StatusCode> {
    channel_access(&state, channel_id, me).await?;
    mark_read(&state, me, channel_id, req.message_id).await?;
    state.bus.publish(
        Topic::User(me),
        ServerEvent::MessageAck {
            channel_id,
            message_id: req.message_id,
        },
    );
    Ok(StatusCode::NO_CONTENT)
}

#[derive(sqlx::FromRow)]
struct ReadStateRow {
    channel_id: i64,
    last_message_id: Option<i64>,
    last_read_id: Option<i64>,
    mention_count: i64,
}

/// Read states of the given channels (which the user must be able to see).
pub async fn load_read_states(
    state: &AppState,
    user: Snowflake,
    channels: &[Snowflake],
) -> ApiResult<Vec<ReadState>> {
    if channels.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i64> = channels.iter().copied().map(db_id).collect();
    let cap = i64::from(limits::UNREAD_COUNT_MAX);
    // Messages = plaintext or MLS application messages (no commits).
    let rows: Vec<ReadStateRow> = sqlx::query_as(&format!(
        "SELECT c.id AS channel_id, r.last_read_id,
                (SELECT m.id FROM messages m
                 WHERE m.channel_id = c.id AND (m.mls_kind IS NULL OR m.mls_kind = $3)
                 ORDER BY m.id DESC LIMIT 1) AS last_message_id,
                CASE WHEN c.kind = {KIND_DM} THEN
                    (SELECT count(*) FROM (SELECT 1 FROM messages m
                     WHERE m.channel_id = c.id AND m.id > COALESCE(r.last_read_id, 0)
                       AND m.author_id <> $1 AND (m.mls_kind IS NULL OR m.mls_kind = $3)
                     LIMIT $4) x)
                ELSE
                    (SELECT count(*) FROM (SELECT 1 FROM message_mentions mm
                     WHERE mm.user_id = $1 AND mm.channel_id = c.id
                       AND mm.message_id > COALESCE(r.last_read_id, 0)
                     LIMIT $4) x)
                END AS mention_count
         FROM channels c
         LEFT JOIN read_states r ON r.channel_id = c.id AND r.user_id = $1
         WHERE c.id = ANY($2)"
    ))
    .bind(db_id(user))
    .bind(&ids)
    .bind(super::e2ee::MLS_APPLICATION)
    .bind(cap)
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| ReadState {
            channel_id: sf(r.channel_id),
            last_message_id: r.last_message_id.map(sf),
            last_read_id: r.last_read_id.map(sf),
            mention_count: r.mention_count.clamp(0, cap) as u32,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::parse_mentions;

    #[test]
    fn parses_mentions() {
        assert_eq!(
            parse_mentions("hi <@12> and <@3>, again <@12>"),
            vec![3, 12]
        );
        assert!(parse_mentions("<@> <@x> <@12 <12> @12").is_empty());
        assert_eq!(parse_mentions("<@<@7>>"), vec![7]);
        let many: String = (0..80).map(|i| format!("<@{i}>")).collect();
        assert_eq!(parse_mentions(&many).len(), 50);
    }
}
