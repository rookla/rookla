// Moderation, reports, operator tools and account endpoints (milestone M3).
// Mirrors `crates/rookla-proto/src/moderation.rs`.

import { allPages, pageCursor, type ApiClient } from "./client";
import type { DmPolicy, GuildInvite, Id, PrivacySettings, User } from "./types";

export interface Account {
  user: User;
  is_admin: boolean;
  /** Logging in needs a TOTP or recovery code. */
  two_factor?: boolean;
  recovery_codes_left?: number;
}

/** A new TOTP secret, active once a code from it is confirmed. */
export interface TwoFactorSetup {
  /** Base32, for typing into an authenticator app. */
  secret: string;
  /** `otpauth://` URI for the QR code. */
  uri: string;
}

export interface PasswordResetToken {
  token: string;
  expires_at: string;
}

export interface Ban {
  user: User;
  reason: string | null;
  actor_id: Id | null;
  created_at: string;
}

export interface AuditLogEntry {
  id: Id;
  guild_id: Id;
  actor: User | null;
  action: string;
  target_id: Id | null;
  details: Record<string, string>;
  created_at: string;
}

/** What a server operator did (`GET /admin/audit-log`). */
export type OperatorAuditEntry = Omit<AuditLogEntry, "guild_id">;

export const REPORT_CATEGORIES = [
  "spam",
  "harassment",
  "hate",
  "violence",
  "sexual",
  "illegal",
  "other",
] as const;
export type ReportCategory = (typeof REPORT_CATEGORIES)[number];
export type ReportStatus = "open" | "resolved" | "dismissed";

export interface Report {
  id: Id;
  guild_id: Id | null;
  channel_id: Id;
  message_id: Id;
  reporter: User;
  reported_user: User;
  category: ReportCategory;
  reason: string;
  message_content: string;
  /** Content supplied by the reporter for an encrypted message. */
  content_unverified?: boolean;
  status: ReportStatus;
  escalated: boolean;
  resolution: string | null;
  created_at: string;
  resolved_at: string | null;
}

/** What waits for my decision on a server (`GET /users/@me/reviews`). */
export interface OpenReviews {
  /** Guilds with open reports I may handle. */
  guilds: { guild_id: Id; reports: number }[];
  /** Open escalated reports (0 unless I'm an operator). */
  reports: number;
  /** Decorations to review (0 unless I'm a reviewer). */
  decorations: number;
}

export interface AdminUser {
  user: User;
  is_admin: boolean;
  suspended: boolean;
  suspension_reason: string | null;
  created_at: string;
  storage_used_bytes?: number;
  /** null = no limit. */
  quota_bytes?: number | null;
  /** Set by an operator (else the server default applies). */
  quota_override?: boolean;
  /** Communities on this server the user is a member of. */
  guild_count?: number;
  deleted?: boolean;
  /** A user of another server who joined communities here. */
  remote?: boolean;
  two_factor?: boolean;
  /** A temporary password set by an operator has not been replaced yet. */
  must_change_password?: boolean;
  /** The account whose invite created this one. */
  invited_by?: User | null;
}

export type AdminUserFilter = "all" | "local" | "remote" | "suspended";

/** Totals for the operator's dashboard (`GET /admin/overview`). */
export interface AdminOverview {
  local_users: number;
  remote_users: number;
  suspended_users: number;
  guilds: number;
  channels: number;
  messages: number;
  storage_used_bytes: number;
}

/** A community hosted on this server (`GET /admin/guilds`). */
export interface AdminGuild {
  id: Id;
  name: string;
  owner: User;
  created_at: string;
  member_count: number;
  remote_member_count: number;
  channel_count: number;
  message_count: number;
  last_message_at: string | null;
  storage_used_bytes: number;
}

/** Page size of the operator's user and community lists. */
export const ADMIN_PAGE = 50;

/** An invite code for creating an account on an invite-only server. */
export interface RegistrationInvite {
  code: string;
  created_by: User | null;
  created_at: string;
  expires_at: string | null;
  max_uses: number | null;
  uses: number;
  /** Created by a member rather than an operator. */
  by_member?: boolean;
}

export type RegistrationMode = "open" | "invite" | "closed";

export interface RegistrationInfo {
  mode: RegistrationMode;
  /** Members may invite people (only while `mode` is `invite`). */
  member_invites?: boolean;
}

/** Whether members may create registration invites (operator setting). */
export interface MemberInviteSettings {
  enabled: boolean;
  /** Open invites a member may have at once (1-100). */
  max_open: number;
}

/** The caller's own registration invites. */
export interface MyRegistrationInvites {
  max_open: number;
  invites: RegistrationInvite[];
  /** Accounts created with the caller's invites, newest first. */
  invited: User[];
}

/** One account in the invite tree. */
export interface InviteTreeEntry {
  user: User;
  /** null = a root (registered without a member's or operator's invite). */
  invited_by: Id | null;
  created_at: string;
  is_admin: boolean;
  suspended: boolean;
  deleted: boolean;
}

export interface ResolveRequest {
  status: "resolved" | "dismissed";
  resolution?: string;
  delete_message?: boolean;
}

const q = (params: Record<string, string | undefined>) => {
  const s = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v) s.set(k, v);
  const str = s.toString();
  return str ? `?${str}` : "";
};

// ---------------------------------------------------------------- account

export const getAccount = (api: ApiClient) => api.request<Account>("GET", "/users/@me/account");
export const updateMe = (api: ApiClient, displayName: string) =>
  api.request<User>("PATCH", "/users/@me", { display_name: displayName });
export const changePassword = (api: ApiClient, current: string, next: string) =>
  api.request<void>("POST", "/users/@me/password", {
    current_password: current,
    new_password: next,
  });
export const setupTwoFactor = (api: ApiClient) => api.request<TwoFactorSetup>("POST", "/users/@me/two-factor/setup");
/** Turns two-factor authentication on; returns the recovery codes. */
export const enableTwoFactor = (api: ApiClient, password: string, code: string) =>
  api.request<{ codes: string[] }>("POST", "/users/@me/two-factor/enable", { password, code });
export const disableTwoFactor = (api: ApiClient, password: string, code: string) =>
  api.request<void>("POST", "/users/@me/two-factor/disable", { password, code });
export const regenerateRecoveryCodes = (api: ApiClient, password: string, code: string) =>
  api.request<{ codes: string[] }>("POST", "/users/@me/two-factor/recovery-codes", { password, code });
/** Everything the server stores about me, as JSON. */
export const exportData = (api: ApiClient) => api.request<unknown>("GET", "/users/@me/export");
export const deleteAccount = (api: ApiClient, password: string, deleteMessages: boolean) =>
  api.request<void>("DELETE", "/users/@me", { password, delete_messages: deleteMessages });
export const updatePrivacy = (api: ApiClient, dmPolicy: DmPolicy) =>
  api.request<PrivacySettings>("PATCH", "/users/@me/privacy", { dm_policy: dmPolicy });
export const blockUser = (api: ApiClient, handle: string) =>
  api.request<PrivacySettings>("PUT", `/users/@me/blocks/${encodeURIComponent(handle)}`);
export const unblockUser = (api: ApiClient, handle: string) =>
  api.request<PrivacySettings>("DELETE", `/users/@me/blocks/${encodeURIComponent(handle)}`);
export const openReviews = (api: ApiClient) => api.request<OpenReviews>("GET", "/users/@me/reviews");
export const myReports = (api: ApiClient) => api.request<Report[]>("GET", "/users/@me/reports");

// ------------------------------------------------------------ moderation

export const kick = (api: ApiClient, guildId: Id, userId: Id, reason?: string) =>
  api.request<void>("DELETE", `/guilds/${guildId}/members/${userId}${q({ reason })}`);
export const ban = (
  api: ApiClient,
  guildId: Id,
  userId: Id,
  reason?: string,
  deleteMessageSeconds?: number,
) =>
  api.request<void>("PUT", `/guilds/${guildId}/bans/${userId}`, {
    reason: reason || null,
    delete_message_seconds: deleteMessageSeconds || null,
  });
export const unban = (api: ApiClient, guildId: Id, userId: Id) =>
  api.request<void>("DELETE", `/guilds/${guildId}/bans/${userId}`);
export const listBans = (api: ApiClient, guildId: Id) =>
  allPages((after) => api.request<Ban[]>("GET", `/guilds/${guildId}/bans${after ? `?after=${after}` : ""}`), (b) => pageCursor(b.user.id, b.created_at));
export const listInvites = (api: ApiClient, guildId: Id) =>
  api.request<GuildInvite[]>("GET", `/guilds/${guildId}/invites`);
export const withdrawInvite = (api: ApiClient, code: string) =>
  api.request<void>("DELETE", `/invites/${encodeURIComponent(code)}`);
export const auditLog = (api: ApiClient, guildId: Id, before?: Id) =>
  api.request<AuditLogEntry[]>("GET", `/guilds/${guildId}/audit-log${q({ before, limit: "50" })}`);

// --------------------------------------------------------------- reports

export const reportMessage = (
  api: ApiClient,
  channelId: Id,
  messageId: Id,
  category: ReportCategory,
  reason: string,
  escalate: boolean,
  /** Decrypted content of an encrypted message. */
  content?: string,
  /** Franking key (and the message whose tag covers `content`) to verify it. */
  franking?: { message: Id; key: string },
) =>
  api.request<Report>("POST", `/channels/${channelId}/messages/${messageId}/report`, {
    category,
    reason,
    escalate,
    ...(content !== undefined ? { content } : {}),
    ...(franking ? { franking_key: franking.key, franking_message: franking.message } : {}),
  });
export const guildReports = (api: ApiClient, guildId: Id, status: ReportStatus = "open") =>
  api.request<Report[]>("GET", `/guilds/${guildId}/reports${q({ status })}`);
export const resolveGuildReport = (api: ApiClient, guildId: Id, reportId: Id, req: ResolveRequest) =>
  api.request<Report>("POST", `/guilds/${guildId}/reports/${reportId}/resolve`, req);
export const escalateGuildReport = (api: ApiClient, guildId: Id, reportId: Id) =>
  api.request<Report>("POST", `/guilds/${guildId}/reports/${reportId}/escalate`);

// ----------------------------------------------------------------- admin

export const adminReports = (api: ApiClient, status: ReportStatus = "open") =>
  api.request<Report[]>("GET", `/admin/reports${q({ status })}`);
export const adminResolveReport = (api: ApiClient, reportId: Id, req: ResolveRequest) =>
  api.request<Report>("POST", `/admin/reports/${reportId}/resolve`, req);
export const adminUsers = (api: ApiClient, query: string, filter: AdminUserFilter = "all", offset = 0) =>
  api.request<AdminUser[]>("GET", `/admin/users${q({ q: query || undefined, filter, offset: offset ? String(offset) : undefined })}`);
export const adminOverview = (api: ApiClient) => api.request<AdminOverview>("GET", "/admin/overview");
export const adminGuilds = (api: ApiClient, query: string, offset = 0) =>
  api.request<AdminGuild[]>("GET", `/admin/guilds${q({ q: query || undefined, offset: offset ? String(offset) : undefined })}`);
export const adminDeleteGuild = (api: ApiClient, guildId: Id) => api.request<void>("DELETE", `/admin/guilds/${guildId}`);
export const suspendUser = (api: ApiClient, userId: Id, reason?: string) =>
  api.request<AdminUser>("PUT", `/admin/users/${userId}/suspension`, { reason: reason || null });
export const unsuspendUser = (api: ApiClient, userId: Id) =>
  api.request<AdminUser>("DELETE", `/admin/users/${userId}/suspension`);
export const adminAuditLog = (api: ApiClient, before?: Id) =>
  api.request<OperatorAuditEntry[]>("GET", `/admin/audit-log${q({ before, limit: "50" })}`);
export interface ReportStats {
  from: string;
  to: string;
  categories: { category: string; open: number; resolved: number; dismissed: number }[];
  escalated: number;
  median_hours_to_decision: number | null;
  guild_actions: Record<string, number>;
  operator_actions: Record<string, number>;
  retention_days: number | null;
}
/** Numbers for a transparency report (RFC 3339 bounds, `to` exclusive). */
export const reportStats = (api: ApiClient, from: string, to: string) =>
  api.request<ReportStats>("GET", `/admin/reports/stats${q({ from, to })}`);
/** A storage quota for one user; null = no limit. */
export const registrationInvites = (api: ApiClient) =>
  api.request<RegistrationInvite[]>("GET", "/admin/registration-invites");
export const createRegistrationInvite = (api: ApiClient, maxUses: number | null, maxAgeSecs: number | null) =>
  api.request<RegistrationInvite>("POST", "/admin/registration-invites", { max_uses: maxUses, max_age_secs: maxAgeSecs });
export const deleteRegistrationInvite = (api: ApiClient, code: string) =>
  api.request<void>("DELETE", `/admin/registration-invites/${encodeURIComponent(code)}`);
export const registrationInfo = (api: ApiClient) => api.request<RegistrationInfo>("GET", "/auth/registration");
export interface PublicDirectorySettings {
  enabled: boolean;
}
export const publicDirectorySettings = (api: ApiClient) => api.request<PublicDirectorySettings>("GET", "/admin/public-directory");
export const setPublicDirectorySettings = (api: ApiClient, settings: PublicDirectorySettings) =>
  api.request<PublicDirectorySettings>("PUT", "/admin/public-directory", settings);
export const memberInviteSettings = (api: ApiClient) => api.request<MemberInviteSettings>("GET", "/admin/member-invites");
export const setMemberInviteSettings = (api: ApiClient, settings: MemberInviteSettings) =>
  api.request<MemberInviteSettings>("PUT", "/admin/member-invites", settings);
export const inviteTree = (api: ApiClient) => api.request<InviteTreeEntry[]>("GET", "/admin/invite-tree");
/** How many accounts suspendBranch would suspend. */
export const branchSize = async (api: ApiClient, userId: Id) =>
  (await api.request<{ suspended: number }>("GET", `/admin/users/${userId}/branch-suspension`)).suspended;
export const suspendBranch = (api: ApiClient, userId: Id, reason?: string) =>
  api.request<{ suspended: number }>("PUT", `/admin/users/${userId}/branch-suspension`, { reason: reason || null });
export const myRegistrationInvites = (api: ApiClient) => api.request<MyRegistrationInvites>("GET", "/registration-invites");
export const createMemberInvite = (api: ApiClient, maxAgeSecs: number) =>
  api.request<RegistrationInvite>("POST", "/registration-invites", { max_age_secs: maxAgeSecs });
export const deleteMemberInvite = (api: ApiClient, code: string) =>
  api.request<void>("DELETE", `/registration-invites/${encodeURIComponent(code)}`);
export const setUserQuota = (api: ApiClient, userId: Id, quotaBytes: number | null) =>
  api.request<AdminUser>("PUT", `/admin/users/${userId}/quota`, { quota_bytes: quotaBytes });
export const resetUserQuota = (api: ApiClient, userId: Id) =>
  api.request<AdminUser>("DELETE", `/admin/users/${userId}/quota`);
export const createPasswordReset = (api: ApiClient, userId: Id) =>
  api.request<PasswordResetToken>("POST", `/admin/users/${userId}/password-reset`);
export const setTemporaryPassword = (api: ApiClient, userId: Id, password: string) =>
  api.request<AdminUser>("PUT", `/admin/users/${userId}/password`, { password });
export const adminDisableTwoFactor = (api: ApiClient, userId: Id) =>
  api.request<AdminUser>("DELETE", `/admin/users/${userId}/two-factor`);
