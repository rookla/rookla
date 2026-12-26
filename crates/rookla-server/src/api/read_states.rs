//! Read markers and @mentions.
//!
//! Each user has one read position per channel (`read_states`), kept on the
//! server hosting the channel so all devices agree. Plaintext guild
//! messages may mention users (`<@id>`), roles (`<@&id>`), `@everyone` and
//! `@here`; the mentioned members are recorded in `message_mentions` to
//! count unread mentions per channel. Encrypted messages are opaque to the
//! server: their clients count mentions themselves. In DMs every unread
//! message from the other side counts.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{limits, AckRequest, ReadState};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::{Permissions, Snowflake};
use sqlx::AssertSqlSafe;

use super::{channel_access, ChannelAccess, KIND_DM};
use crate::auth::AuthUser;
use crate::error::ApiResult;
use crate::events::Topic;
use crate::state::{db_id, sf, AppState};

/// Mentions written in a message, before permission checks.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Mentions {
    /// `<@id>`, sorted, at most [`limits::MENTIONS_MAX`].
    pub users: Vec<i64>,
    /// `<@&id>`, sorted, at most [`limits::MENTIONS_MAX`].
    pub roles: Vec<i64>,
    pub everyone: bool,
    pub here: bool,
}

fn is_word(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric() || c == '_')
}

/// Finds `@word` as a whole word (not inside `mail@everyone.org`).
fn has_keyword(content: &str, word: &str) -> bool {
    content.match_indices(word).any(|(i, _)| {
        !is_word(content[..i].chars().next_back())
            && !is_word(content[i + word.len()..].chars().next())
    })
}

/// Characters a backslash escapes in the client's markdown.
const ESCAPABLE: &str = "\\`*_~|[]()<>#@-.!>:";

/// Blanks out what the client renders literally: fenced code blocks, code
/// spans and backslash escapes. Mentions there are shown as plain text, so
/// they must not notify anyone. Mirrors `client/src/markdown.ts`.
pub fn outside_code(content: &str) -> String {
    let blank = |c: char| if c == '\n' { '\n' } else { ' ' };
    // Fenced blocks: a line starting with ``` up to the next ``` on a later
    // line (or on the same line).
    let lines: Vec<&str> = content.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut n = 0;
    while n < lines.len() {
        let line = lines[n];
        if let Some(after) = line.strip_prefix("```") {
            if let Some(close) = after.find("```") {
                let code_len = 3 + close + 3;
                out.push(
                    line.chars()
                        .take(line[..code_len].chars().count())
                        .map(blank)
                        .collect::<String>()
                        + &line[code_len..],
                );
                n += 1;
                continue;
            }
            if let Some(end) = (n + 1..lines.len()).find(|&k| lines[k].contains("```")) {
                for l in &lines[n..end] {
                    out.push(l.chars().map(blank).collect());
                }
                let closing = lines[end];
                let cut = closing.find("```").map_or(closing.len(), |i| i + 3);
                out.push(closing[..cut].chars().map(blank).collect::<String>() + &closing[cut..]);
                n = end + 1;
                continue;
            }
        }
        out.push(line.to_owned());
        n += 1;
    }
    let text = out.join("\n");

    // Escapes and code spans.
    let chars: Vec<char> = text.chars().collect();
    let mut result = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && chars.get(i + 1).is_some_and(|n| ESCAPABLE.contains(*n)) {
            result.push_str("  ");
            i += 2;
            continue;
        }
        if c == '`' {
            let run = chars[i..].iter().take_while(|&&c| c == '`').count();
            let close = (i + run + 1..=chars.len().saturating_sub(run))
                .find(|&j| chars[j..j + run].iter().all(|&c| c == '`'));
            if let Some(close) = close {
                result.extend(chars[i..close + run].iter().map(|&c| blank(c)));
                i = close + run;
                continue;
            }
            result.extend(&chars[i..i + run]);
            i += run;
            continue;
        }
        result.push(c);
        i += 1;
    }
    result
}

pub fn parse_mentions(content: &str) -> Mentions {
    let scoped = outside_code(content);
    let content = scoped.as_str();
    let mut users = BTreeSet::new();
    let mut roles = BTreeSet::new();
    let mut rest = content;
    while let Some(start) = rest.find("<@") {
        rest = &rest[start + 2..];
        let (set, body) = match rest.strip_prefix('&') {
            Some(body) => (&mut roles, body),
            None => (&mut users, rest),
        };
        let digits = body.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && body.as_bytes().get(digits) == Some(&b'>') {
            if let Ok(id) = body[..digits].parse::<i64>() {
                if set.len() < limits::MENTIONS_MAX {
                    set.insert(id);
                }
            }
        }
    }
    Mentions {
        users: users.into_iter().collect(),
        roles: roles.into_iter().collect(),
        everyone: has_keyword(content, "@everyone"),
        here: has_keyword(content, "@here"),
    }
}

/// Records who a plaintext guild message mentions, replacing earlier
/// mentions of the same message (after an edit), and stores which
/// mentions took effect on the message. Only guild members count and
/// authors never mention themselves. `@everyone`, `@here` and roles that
/// aren't mentionable need `MENTION_EVERYONE` in the channel; `@here`
/// reaches members connected to the gateway right now. DMs need no
/// records: every message there counts for the other participant.
pub async fn store_mentions(
    state: &AppState,
    conn: &mut sqlx::PgConnection,
    access: &ChannelAccess,
    channel_id: Snowflake,
    message_id: Snowflake,
    author: Snowflake,
    content: &str,
) -> ApiResult<()> {
    let ChannelAccess::Guild { guild_id, access } = access else {
        return Ok(());
    };
    let guild = db_id(*guild_id);
    let parsed = parse_mentions(content);
    let privileged = access.permissions.has(Permissions::MENTION_EVERYONE);
    let roles: Vec<i64> = if parsed.roles.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar(
            "SELECT id FROM roles
             WHERE guild_id = $1 AND id = ANY($2) AND id <> $1 AND (mentionable OR $3)
             ORDER BY id",
        )
        .bind(guild)
        .bind(&parsed.roles)
        .bind(privileged)
        .fetch_all(&mut *conn)
        .await?
    };
    let everyone = parsed.everyone && privileged;
    let here = parsed.here && privileged && !everyone;
    let online: Vec<i64> = if here {
        state
            .guard
            .connected_users()
            .into_iter()
            .map(db_id)
            .collect()
    } else {
        Vec::new()
    };

    sqlx::query(
        "UPDATE messages SET mention_everyone = $2, mention_here = $3, mention_roles = $4
         WHERE id = $1",
    )
    .bind(db_id(message_id))
    .bind(everyone)
    .bind(here)
    .bind(&roles)
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM message_mentions WHERE message_id = $1")
        .bind(db_id(message_id))
        .execute(&mut *conn)
        .await?;
    if parsed.users.is_empty() && roles.is_empty() && !everyone && !here {
        return Ok(());
    }
    // Mentioned members with their roles; only those who can see the
    // channel get a record (otherwise it would turn up as unread later).
    let candidates: Vec<(i64, Vec<i64>)> = sqlx::query_as(
        "SELECT m.user_id,
                COALESCE(array_agg(mr.role_id) FILTER (WHERE mr.role_id IS NOT NULL), '{}')
         FROM members m
         LEFT JOIN member_roles mr ON mr.guild_id = m.guild_id AND mr.user_id = m.user_id
         WHERE m.guild_id = $1 AND m.user_id <> $2
           AND ($3 OR m.user_id = ANY($4) OR m.user_id = ANY($5)
                OR EXISTS (SELECT 1 FROM member_roles r
                           WHERE r.guild_id = m.guild_id AND r.user_id = m.user_id
                             AND r.role_id = ANY($6)))
         GROUP BY m.user_id",
    )
    .bind(guild)
    .bind(db_id(author))
    .bind(everyone)
    .bind(&parsed.users)
    .bind(&online)
    .bind(&roles)
    .fetch_all(&mut *conn)
    .await?;
    if candidates.is_empty() {
        return Ok(());
    }
    let snapshot = super::perms::GuildSnapshot::load_on(&mut *conn, *guild_id).await?;
    let channel = db_id(channel_id);
    let users: Vec<i64> = candidates
        .into_iter()
        .filter_map(|(user, role_ids)| {
            snapshot
                .can_view(channel, sf(user), role_ids)
                .then_some(user)
        })
        .collect();
    sqlx::query(
        "INSERT INTO message_mentions (message_id, user_id, channel_id)
         SELECT $1, u, $2 FROM unnest($3::BIGINT[]) AS u
         ON CONFLICT DO NOTHING",
    )
    .bind(db_id(message_id))
    .bind(channel)
    .bind(&users)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Marks every text channel of a guild read for a member who just joined,
/// so old history and mentions don't show up as unread.
pub async fn mark_guild_read<'e, E: sqlx::PgExecutor<'e>>(
    db: E,
    guild_id: i64,
    user: Snowflake,
) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO read_states (user_id, channel_id, last_read_id)
         SELECT $2, c.id, last.id FROM channels c
         CROSS JOIN LATERAL (SELECT m.id FROM messages m WHERE m.channel_id = c.id
                             ORDER BY m.id DESC LIMIT 1) last
         WHERE c.guild_id = $1
         ON CONFLICT (user_id, channel_id)
         DO UPDATE SET last_read_id = GREATEST(read_states.last_read_id, EXCLUDED.last_read_id)",
    )
    .bind(guild_id)
    .bind(db_id(user))
    .execute(db)
    .await?;
    Ok(())
}

/// Moves the user's read position forward (never back).
pub async fn mark_read(
    db: impl sqlx::PgExecutor<'_>,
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
    .execute(db)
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
    // Not beyond the newest message, or coming ones would count as read.
    let newest: Option<i64> =
        sqlx::query_scalar("SELECT max(id) FROM messages WHERE channel_id = $1")
            .bind(db_id(channel_id))
            .fetch_one(&state.db)
            .await?;
    let Some(newest) = newest.map(sf) else {
        return Ok(StatusCode::NO_CONTENT);
    };
    let message_id = req.message_id.min(newest);
    mark_read(&state.db, me, channel_id, message_id).await?;
    state.bus.publish(
        Topic::User(me),
        ServerEvent::MessageAck {
            channel_id,
            message_id,
        },
    );
    Ok(StatusCode::NO_CONTENT)
}

#[derive(sqlx::FromRow)]
struct ReadStateRow {
    channel_id: i64,
    last_message_id: Option<i64>,
    last_read_id: Option<i64>,
    mention_ids: Vec<i64>,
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
    // Messages = plaintext or MLS application messages (no commits, no
    // encrypted edits).
    let rows: Vec<ReadStateRow> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT c.id AS channel_id, r.last_read_id,
                (SELECT m.id FROM messages m
                 WHERE m.channel_id = c.id AND (m.mls_kind IS NULL OR (m.mls_kind = $3 AND NOT m.mls_edit))
                 ORDER BY m.id DESC LIMIT 1) AS last_message_id,
                CASE WHEN c.kind = {KIND_DM} THEN
                    ARRAY(SELECT m.id FROM messages m
                     WHERE m.channel_id = c.id AND m.id > COALESCE(r.last_read_id, 0)
                       AND m.author_id <> $1 AND (m.mls_kind IS NULL OR (m.mls_kind = $3 AND NOT m.mls_edit))
                     ORDER BY m.id DESC LIMIT $4)
                ELSE
                    ARRAY(SELECT mm.message_id FROM message_mentions mm
                     WHERE mm.user_id = $1 AND mm.channel_id = c.id
                       AND mm.message_id > COALESCE(r.last_read_id, 0)
                     ORDER BY mm.message_id DESC LIMIT $4)
                END AS mention_ids
         FROM channels c
         LEFT JOIN read_states r ON r.channel_id = c.id AND r.user_id = $1
         WHERE c.id = ANY($2)"
    )))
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
            mention_count: r.mention_ids.len() as u32,
            mention_ids: r.mention_ids.into_iter().map(sf).collect(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::parse_mentions;

    #[test]
    fn parses_user_and_role_mentions() {
        let m = parse_mentions("hi <@12> and <@3>, again <@12>, team <@&9> <@&9>");
        assert_eq!(m.users, vec![3, 12]);
        assert_eq!(m.roles, vec![9]);
        assert!(!m.everyone && !m.here);
        let none = parse_mentions("<@> <@x> <@12 <12> @12 <@&> <&@5>");
        assert!(none.users.is_empty() && none.roles.is_empty());
        assert_eq!(parse_mentions("<@<@7>>").users, vec![7]);
        let many: String = (0..80).map(|i| format!("<@{i}><@&{i}>")).collect();
        let m = parse_mentions(&many);
        assert_eq!((m.users.len(), m.roles.len()), (50, 50));
    }

    #[test]
    fn ignores_code_and_escapes() {
        let m = parse_mentions("`<@1>` ``<@2> ` x`` \\<@3> \\@everyone <@4>");
        assert_eq!(m.users, vec![4]);
        assert!(!m.everyone);
        let m = parse_mentions("```\n@everyone <@5>\n``` <@6>\n```js <@7>```\n`unclosed <@8>");
        assert_eq!(m.users, vec![6, 8]);
        assert!(!m.everyone);
        assert_eq!(parse_mentions("```\nnever closed <@9>").users, vec![9]);
    }

    #[test]
    fn parses_everyone_and_here_as_words() {
        assert!(parse_mentions("@everyone look").everyone);
        assert!(parse_mentions("hey, @here!").here);
        assert!(!parse_mentions("mail@everyone.org").everyone);
        assert!(!parse_mentions("@heretic").here);
        assert!(!parse_mentions("@everyones").everyone);
    }
}
