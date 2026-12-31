//! Moderation, reporting and account payloads (milestone M3).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::api::User;
use crate::Snowflake;

/// Limits enforced by servers.
pub mod limits {
    pub const REASON_MAX: usize = 512;
    pub const RESOLUTION_MAX: usize = 1024;
    /// Messages of a banned user can be purged up to this far back.
    pub const BAN_DELETE_MESSAGES_MAX_SECS: u32 = 7 * 24 * 60 * 60;
    pub const AUDIT_LIMIT_MAX: u32 = 100;
    /// Page size of the operator's user and community lists.
    pub const ADMIN_PAGE: u32 = 50;
    /// Open invites a member may have at once, at most (operator setting).
    pub const MEMBER_INVITE_LIMIT_MAX: u32 = 100;
    /// Lifetime of an invite created by a member, at most (30 days).
    pub const MEMBER_INVITE_MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60;
    /// The invite tree lists at most this many accounts.
    pub const INVITE_TREE_MAX: u32 = 5000;
}

// ------------------------------------------------------------- account

/// The logged-in user plus account-level facts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub user: User,
    /// True for server operators (`ROOKLA_ADMINS`).
    pub is_admin: bool,
    /// Logging in needs a TOTP or recovery code.
    #[serde(default)]
    pub two_factor: bool,
    /// Recovery codes left (0 without two-factor authentication).
    #[serde(default)]
    pub recovery_codes_left: u32,
}

// ------------------------------------------------- two-factor and resets

/// `POST /users/@me/two-factor/setup`: a new, not yet active TOTP secret.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TwoFactorSetup {
    /// Base32, for typing into an authenticator app.
    pub secret: String,
    /// `otpauth://` URI, for a QR code.
    pub uri: String,
}

/// Confirms a two-factor change: `POST /users/@me/two-factor/enable`
/// (code from the pending secret), `.../disable` and
/// `.../recovery-codes` (TOTP or recovery code).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TwoFactorRequest {
    pub password: String,
    pub code: String,
}

/// Fresh single-use recovery codes, shown once.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryCodes {
    pub codes: Vec<String>,
}

/// `POST /admin/users/{user}/password-reset`: a single-use token for
/// `POST /auth/password-reset`, handed to the user by the operator.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasswordResetToken {
    pub token: String,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

/// `PUT /admin/users/{user}/password`: a temporary password the user must
/// replace at the next login.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetTemporaryPasswordRequest {
    pub password: String,
}

/// `POST /auth/password-reset`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResetPasswordRequest {
    pub token: String,
    pub new_password: String,
}

/// The account whose password was reset, so the client can log in.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResetPasswordResponse {
    pub username: String,
}

// ------------------------------------------------------------- privacy

/// Who may open a new DM with a user. Existing DMs are not affected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DmPolicy {
    Everyone,
    /// Only users who share a guild with the recipient.
    #[default]
    SharedGuilds,
    Nobody,
}

impl DmPolicy {
    pub fn to_db(self) -> i16 {
        match self {
            Self::Everyone => 0,
            Self::SharedGuilds => 1,
            Self::Nobody => 2,
        }
    }

    pub fn from_db(value: i16) -> Self {
        match value {
            0 => Self::Everyone,
            2 => Self::Nobody,
            _ => Self::SharedGuilds,
        }
    }
}

/// `GET /users/@me/privacy`, also sent as `PRIVACY_UPDATE`. Lives at the
/// user's home server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacySettings {
    pub dm_policy: DmPolicy,
    /// Users this user has blocked, on any server.
    pub blocked: Vec<crate::UserId>,
}

/// `PATCH /users/@me/privacy`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdatePrivacyRequest {
    pub dm_policy: Option<DmPolicy>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateMeRequest {
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

/// `DELETE /users/@me`: deletes the account after checking the password.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteAccountRequest {
    pub password: String,
    /// Also delete every message the user wrote (default: keep them,
    /// shown as written by a deleted user).
    #[serde(default)]
    pub delete_messages: bool,
}

// ---------------------------------------------------------------- bans

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BanRequest {
    pub reason: Option<String>,
    /// Also delete the user's messages in this guild from the last N
    /// seconds (max. 7 days).
    pub delete_message_seconds: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ban {
    pub user: User,
    pub reason: Option<String>,
    pub actor_id: Option<Snowflake>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Optional query of `DELETE /guilds/{id}/members/{user}` (kick).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KickQuery {
    pub reason: Option<String>,
}

// ----------------------------------------------------------- audit log

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditLogEntry {
    pub id: Snowflake,
    pub guild_id: Snowflake,
    /// Missing if the acting account was deleted.
    pub actor: Option<User>,
    /// Stable action name, e.g. `member_ban`, `channel_create`.
    pub action: String,
    pub target_id: Option<Snowflake>,
    pub details: BTreeMap<String, String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// `GET /admin/reports/stats?from=&to=` (RFC 3339): numbers for a
/// transparency report. Covers all reports on this server, including the
/// ones handled by guild moderators.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportStatsQuery {
    #[serde(with = "time::serde::rfc3339")]
    pub from: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub to: OffsetDateTime,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportStats {
    #[serde(with = "time::serde::rfc3339")]
    pub from: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub to: OffsetDateTime,
    /// Reports created in the period, by category.
    pub categories: Vec<ReportCategoryStats>,
    /// Of those, escalated to the server operators.
    pub escalated: i64,
    /// Median time from report to decision, for decided reports.
    pub median_hours_to_decision: Option<f64>,
    /// Moderation actions in the period by action name, from guild audit
    /// logs (e.g. `member_ban`, `message_delete`).
    pub guild_actions: BTreeMap<String, i64>,
    /// Operator actions in the period (e.g. `user_suspend`, `guild_delete`).
    pub operator_actions: BTreeMap<String, i64>,
    /// Closed reports are deleted after this many days (none = kept).
    pub retention_days: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportCategoryStats {
    pub category: String,
    pub open: i64,
    pub resolved: i64,
    pub dismissed: i64,
}

/// An entry of the operator audit log (`GET /admin/audit-log`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperatorAuditEntry {
    pub id: Snowflake,
    /// Missing if the operator's account was deleted.
    pub actor: Option<User>,
    /// `user_suspend`, `user_unsuspend`, `quota_set`, `quota_reset`,
    /// `guild_delete` or `report_resolve`.
    pub action: String,
    pub target_id: Option<Snowflake>,
    /// E.g. `user` (handle), `guild` (name), `reason`, `quota_bytes`.
    pub details: BTreeMap<String, String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuditLogQuery {
    pub before: Option<Snowflake>,
    pub limit: Option<u32>,
}

// ------------------------------------------------------------- reports

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportCategory {
    Spam,
    Harassment,
    Hate,
    Violence,
    Sexual,
    /// Possibly illegal content: always escalated to the server operators.
    Illegal,
    Other,
}

impl ReportCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Spam => "spam",
            Self::Harassment => "harassment",
            Self::Hate => "hate",
            Self::Violence => "violence",
            Self::Sexual => "sexual",
            Self::Illegal => "illegal",
            Self::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "spam" => Self::Spam,
            "harassment" => Self::Harassment,
            "hate" => Self::Hate,
            "violence" => Self::Violence,
            "sexual" => Self::Sexual,
            "illegal" => Self::Illegal,
            "other" => Self::Other,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportStatus {
    Open,
    /// Action was taken.
    Resolved,
    /// No violation found.
    Dismissed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateReportRequest {
    pub category: ReportCategory,
    #[serde(default)]
    pub reason: String,
    /// Also send the report to the server operators.
    #[serde(default)]
    pub escalate: bool,
    /// Decrypted content of a message in an encrypted channel, supplied by
    /// the reporter (the server only has ciphertext).
    #[serde(default)]
    pub content: Option<String>,
    /// Franking key from the decrypted payload: lets the server verify
    /// `content` against the tag stored with the message.
    #[serde(default)]
    pub franking_key: Option<String>,
    /// The message whose tag covers `content`, if not the reported one
    /// (the latest edit of it, by the same author in the same channel).
    #[serde(default)]
    pub franking_message: Option<Snowflake>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub id: Snowflake,
    pub guild_id: Option<Snowflake>,
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub reporter: User,
    pub reported_user: User,
    pub category: ReportCategory,
    pub reason: String,
    /// Snapshot of the message at report time.
    pub message_content: String,
    /// `message_content` was supplied by the reporter for an encrypted
    /// message and could not be verified by the server.
    #[serde(default)]
    pub content_unverified: bool,
    pub status: ReportStatus,
    pub escalated: bool,
    pub resolution: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub resolved_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolveReportRequest {
    /// `resolved` or `dismissed`.
    pub status: ReportStatus,
    pub resolution: Option<String>,
    /// Delete the reported message as part of the resolution.
    #[serde(default)]
    pub delete_message: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReportQuery {
    /// Defaults to open reports.
    pub status: Option<ReportStatus>,
    pub before: Option<Snowflake>,
}

/// `GET /users/@me/reviews`: what waits for the caller's decision here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenReviews {
    /// Guilds with open reports the caller may handle.
    pub guilds: Vec<GuildOpenReports>,
    /// Open escalated reports (0 unless the caller is an operator).
    pub reports: u64,
    /// Decorations to review (0 unless the caller is a reviewer).
    pub decorations: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuildOpenReports {
    pub guild_id: Snowflake,
    pub reports: u64,
}

// --------------------------------------------------------------- admin

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminUser {
    pub user: User,
    pub is_admin: bool,
    pub suspended: bool,
    pub suspension_reason: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Storage the user's attachments on this server use.
    #[serde(default)]
    pub storage_used_bytes: u64,
    /// The quota that applies to the user; `None` = no limit.
    #[serde(default)]
    pub quota_bytes: Option<u64>,
    /// An operator set the quota (else the server default applies).
    #[serde(default)]
    pub quota_override: bool,
    /// Communities on this server the user is a member of.
    #[serde(default)]
    pub guild_count: u64,
    /// The account was deleted (kept as a tombstone).
    #[serde(default)]
    pub deleted: bool,
    /// A user of another server who joined communities here.
    #[serde(default)]
    pub remote: bool,
    /// The account has two-factor authentication.
    #[serde(default)]
    pub two_factor: bool,
    /// An operator set a temporary password the user has not replaced yet.
    #[serde(default)]
    pub must_change_password: bool,
    /// The account whose invite created this one.
    #[serde(default)]
    pub invited_by: Option<User>,
}

/// `PUT /admin/users/{user}/quota`; `DELETE` restores the server default.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SetQuotaRequest {
    /// `None` = no limit.
    pub quota_bytes: Option<u64>,
}

/// An invite code for creating an account while registration is
/// invite-only (`GET /admin/registration-invites`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistrationInvite {
    pub code: String,
    /// The operator who created it (`None`: created by the server app).
    pub created_by: Option<User>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    pub max_uses: Option<i32>,
    pub uses: i32,
    /// Created by a member rather than an operator.
    #[serde(default)]
    pub by_member: bool,
}

/// `POST /admin/registration-invites`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateRegistrationInviteRequest {
    /// How many accounts may be created with it (`None` = unlimited).
    #[serde(default)]
    pub max_uses: Option<i32>,
    /// Lifetime in seconds (`None` = never expires).
    #[serde(default)]
    pub max_age_secs: Option<u64>,
}

/// How accounts can be created on a server (`GET /auth/registration`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegistrationMode {
    Open,
    Invite,
    Closed,
}

/// `GET /auth/registration`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistrationInfo {
    pub mode: RegistrationMode,
    /// Members may invite people (only while `mode` is `invite`).
    #[serde(default)]
    pub member_invites: bool,
}

/// `GET`/`PUT /admin/member-invites`: whether members may create
/// registration invites while registration is invite-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberInviteSettings {
    pub enabled: bool,
    /// Open (unused, unexpired) invites a member may have at once,
    /// 1 to [`limits::MEMBER_INVITE_LIMIT_MAX`].
    pub max_open: u32,
}

/// `GET`/`PUT /admin/public-directory`: whether the server lists its
/// public guilds (`GET /guilds/public`) and lets users join them without
/// an invite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicDirectorySettings {
    pub enabled: bool,
}

/// `POST /registration-invites`: a single-use invite of a member.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateMemberInviteRequest {
    /// Lifetime in seconds, at most [`limits::MEMBER_INVITE_MAX_AGE_SECS`]
    /// (default 7 days).
    #[serde(default)]
    pub max_age_secs: Option<u64>,
}

/// `GET /registration-invites`: the caller's own invites.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MyRegistrationInvites {
    /// Open invites the caller may have at once.
    pub max_open: u32,
    /// The caller's invites that can still be used.
    pub invites: Vec<RegistrationInvite>,
    /// Accounts created with the caller's invites, newest first.
    pub invited: Vec<User>,
}

/// One account in the invite tree (`GET /admin/invite-tree`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InviteTreeEntry {
    pub user: User,
    /// The account whose invite created this one (`None`: a root).
    pub invited_by: Option<Snowflake>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub is_admin: bool,
    pub suspended: bool,
    pub deleted: bool,
}

/// `PUT /admin/users/{user}/branch-suspension`: the result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchSuspension {
    /// Accounts newly suspended (the user and everyone invited below).
    pub suspended: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminUserQuery {
    /// Username prefix or part of the display name.
    pub q: Option<String>,
    /// Defaults to all users.
    pub filter: Option<AdminUserFilter>,
    /// Paging: skip this many results (pages hold [`limits::ADMIN_PAGE`]).
    pub offset: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdminUserFilter {
    #[default]
    All,
    /// Accounts registered on this server.
    Local,
    /// Users of other servers who joined communities here.
    Remote,
    Suspended,
}

/// `GET /admin/overview`: totals for this server.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminOverview {
    pub local_users: u64,
    pub remote_users: u64,
    pub suspended_users: u64,
    pub guilds: u64,
    pub channels: u64,
    pub messages: u64,
    pub storage_used_bytes: u64,
}

/// A community hosted on this server (`GET /admin/guilds`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminGuild {
    pub id: Snowflake,
    pub name: String,
    pub owner: User,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub member_count: u64,
    /// Members whose home is another server.
    pub remote_member_count: u64,
    pub channel_count: u64,
    pub message_count: u64,
    #[serde(with = "time::serde::rfc3339::option", default)]
    pub last_message_at: Option<OffsetDateTime>,
    pub storage_used_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdminGuildQuery {
    /// Part of the community name.
    pub q: Option<String>,
    /// Paging: skip this many results (pages hold [`limits::ADMIN_PAGE`]).
    pub offset: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SuspendRequest {
    pub reason: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_roundtrip() {
        for c in [
            ReportCategory::Spam,
            ReportCategory::Harassment,
            ReportCategory::Hate,
            ReportCategory::Violence,
            ReportCategory::Sexual,
            ReportCategory::Illegal,
            ReportCategory::Other,
        ] {
            assert_eq!(ReportCategory::parse(c.as_str()), Some(c));
            let json = serde_json::to_string(&c).unwrap();
            assert_eq!(json, format!("\"{}\"", c.as_str()));
        }
    }
}
