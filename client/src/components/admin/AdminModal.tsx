import { useEffect, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import {
  ADMIN_PAGE,
  adminAuditLog,
  adminReports,
  adminResolveReport,
  adminDisableTwoFactor,
  adminUsers,
  createPasswordReset,
  resetUserQuota,
  setTemporaryPassword,
  setUserQuota,
  suspendUser,
  unsuspendUser,
  type AdminUser,
  type AdminUserFilter,
  type OperatorAuditEntry,
  type Report,
  reportStats,
  type ReportStats,
  type ReportStatus,
} from "../../api/moderation";
import { useChat } from "../../store/chat";
import { formatSize } from "../../store/files";
import { useApi } from "../../store/session";
import { Avatar, Modal, onTabListKey } from "../common";
import { confirmDialog } from "../dialogs";
import { ReportList } from "../moderation/ReportList";
import { ReviewBadge } from "../ReviewBadge";
import { useOperatorReviews } from "../../store/reviews";
import { Guilds, Overview } from "./Directory";
import { RegistrationInvites } from "./RegistrationInvites";
import { useAction } from "../useAction";

type Tab = "overview" | "users" | "invites" | "guilds" | "reports" | "audit" | "transparency";
const TABS: Tab[] = ["overview", "users", "invites", "guilds", "reports", "audit", "transparency"];

function Reports() {
  const { t } = useTranslation();
  const api = useApi();
  const [status, setStatus] = useState<ReportStatus>("open");
  const [reports, setReports] = useState<Report[] | null>(null);
  const { error, run } = useAction();

  useEffect(() => {
    void run(async () => setReports(await adminReports(api, status)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, status]);

  return (
    <div className="stack">
      <p className="muted small">{t("admin.reportsHint")}</p>
      <select value={status} aria-label={t("reports.filter")} onChange={(e) => setStatus(e.target.value as ReportStatus)}>
        {(["open", "resolved", "dismissed"] as const).map((s) => (
          <option key={s} value={s}>
            {t(`reports.status.${s}`)}
          </option>
        ))}
      </select>
      {error && <p className="error">{error}</p>}
      {reports === null ? (
        <p className="muted">{t("common.loading")}</p>
      ) : (
        <ReportList
          reports={reports}
          onResolve={async (r, req) => {
            const updated = await adminResolveReport(api, r.id, req);
            setReports((list) => (list ?? []).map((x) => (x.id === updated.id ? updated : x)));
          }}
        />
      )}
    </div>
  );
}

const MB = 1024 * 1024;

/** Storage use of a user and an operator-set quota. */
function QuotaEditor({ user, onChange }: { user: AdminUser; onChange: (u: AdminUser) => void }) {
  const { t } = useTranslation();
  const api = useApi();
  const quota = user.quota_bytes ?? null;
  const [mb, setMb] = useState(quota === null ? "" : String(Math.round(quota / MB)));
  const { error, busy, run } = useAction();
  const used = formatSize(user.storage_used_bytes ?? 0);
  const value = mb.trim();
  const valid = value === "" || /^\d{1,9}$/.test(value);

  return (
    <div className="stack">
      <div className="muted small">
        {quota === null ? t("admin.storageUnlimited", { used }) : t("admin.storage", { used, quota: formatSize(quota) })} (
        {user.quota_override ? t("admin.quotaCustom") : t("admin.quotaDefault")})
      </div>
      <div className="chips">
        <input
          value={mb}
          inputMode="numeric"
          aria-label={t("admin.quotaMb")}
          placeholder={t("admin.quotaMb")}
          onChange={(e) => setMb(e.target.value)}
        />
        <button
          type="button"
          className="secondary"
          disabled={busy || !valid}
          onClick={() => void run(async () => onChange(await setUserQuota(api, user.user.id, value === "" ? null : Number(value) * MB)))}
        >
          {t("admin.setQuota")}
        </button>
        {user.quota_override && (
          <button
            type="button"
            className="secondary"
            disabled={busy}
            onClick={() =>
              void run(async () => {
                const updated = await resetUserQuota(api, user.user.id);
                setMb(updated.quota_bytes == null ? "" : String(Math.round(updated.quota_bytes / MB)));
                onChange(updated);
              })
            }
          >
            {t("admin.resetQuota")}
          </button>
        )}
      </div>
      {error && <p className="error small">{error}</p>}
    </div>
  );
}

/** The link that opens the web client's password reset with the token. */
export function passwordResetLink(serverUrl: string, token: string): string {
  return `${serverUrl.replace(/\/+$/, "")}/?reset=${encodeURIComponent(token)}`;
}

/** Operator help for a user locked out: reset link, temporary password, 2FA off. */
function AccountAccess({ user, onChange }: { user: AdminUser; onChange: (u: AdminUser) => void }) {
  const { t, i18n } = useTranslation();
  const api = useApi();
  const [link, setLink] = useState<{ url: string; expires: string } | null>(null);
  const [copied, setCopied] = useState(false);
  const [temporary, setTemporary] = useState("");
  const [done, setDone] = useState<string | null>(null);
  const { error, busy, run } = useAction();
  const date = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "medium", timeStyle: "short" });

  const createLink = () =>
    void run(async () => {
      const reset = await createPasswordReset(api, user.user.id);
      setDone(null);
      setCopied(false);
      setLink({ url: passwordResetLink(api.serverUrl, reset.token), expires: date.format(new Date(reset.expires_at)) });
    });

  const setPassword = (e: FormEvent) => {
    e.preventDefault();
    void run(async () => {
      onChange(await setTemporaryPassword(api, user.user.id, temporary));
      setTemporary("");
      setLink(null);
      setDone(t("admin.access.temporarySet"));
    });
  };

  const turnOff2fa = async () => {
    const ok = await confirmDialog({
      title: t("admin.access.disable2fa"),
      message: t("admin.access.disable2faConfirm", { name: user.user.display_name }),
      confirmLabel: t("admin.access.disable2fa"),
      danger: true,
    });
    if (ok) void run(async () => onChange(await adminDisableTwoFactor(api, user.user.id)));
  };

  return (
    <div className="stack">
      <h4 className="section-title">{t("admin.access.title")}</h4>
      <p className="muted small">{t("admin.access.hint")}</p>
      <div className="chips">
        <button type="button" className="secondary" disabled={busy} onClick={createLink}>
          {t("admin.access.createLink")}
        </button>
        {user.two_factor && (
          <button type="button" className="danger" disabled={busy} onClick={() => void turnOff2fa()}>
            {t("admin.access.disable2fa")}
          </button>
        )}
      </div>
      {link && (
        <div className="stack">
          <code className="recovery-key">{link.url}</code>
          <div className="chips">
            <button type="button" className="secondary" onClick={() => void navigator.clipboard?.writeText(link.url).then(() => setCopied(true))}>
              {copied ? t("admin.invites.copied") : t("admin.invites.copy")}
            </button>
            <span className="muted small">{t("admin.access.linkNote", { date: link.expires })}</span>
          </div>
        </div>
      )}
      <form className="chips" onSubmit={setPassword}>
        <input
          type="text"
          required
          minLength={8}
          maxLength={256}
          value={temporary}
          autoComplete="off"
          spellCheck={false}
          aria-label={t("admin.access.temporary")}
          placeholder={t("admin.access.temporary")}
          onChange={(e) => setTemporary(e.target.value)}
        />
        <button type="submit" className="secondary" disabled={busy}>
          {t("admin.access.setTemporary")}
        </button>
      </form>
      {done && <p className="ok small">{done}</p>}
      {error && <p className="error small">{error}</p>}
    </div>
  );
}

function UserRow({ user, onChange }: { user: AdminUser; onChange: (u: AdminUser) => void }) {
  const { t, i18n } = useTranslation();
  const api = useApi();
  const [open, setOpen] = useState(false);
  const [reason, setReason] = useState("");
  const { error, busy, run } = useAction();
  const date = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "medium" });
  const remote = user.remote ?? false;
  const myId = useChat((s) => s.me?.id);

  return (
    <li>
      <Avatar name={user.user.display_name} user={user.user} size={32} />
      <div className="member-admin-body">
        <div className="user-name">
          {user.user.display_name} <span className="muted small">{user.user.handle}</span>
          {user.is_admin && <span className="badge">{t("admin.operator")}</span>}
          {remote && <span className="badge">{t("admin.remote")}</span>}
          {user.suspended && <span className="badge warn">{t("admin.suspended")}</span>}
          {user.deleted && <span className="badge warn">{t("admin.deleted")}</span>}
          {user.two_factor && <span className="badge">{t("admin.twoFactor")}</span>}
          {user.must_change_password && <span className="badge">{t("admin.temporaryPassword")}</span>}
        </div>
        <div className="muted small">
          {[
            t(remote ? "admin.firstSeen" : "admin.registered", { date: date.format(new Date(user.created_at)) }),
            t("admin.guildCount", { count: user.guild_count ?? 0 }),
            formatSize(user.storage_used_bytes ?? 0),
            ...(user.invited_by ? [t("admin.invitedBy", { name: user.invited_by.display_name })] : []),
          ].join(" · ")}
        </div>
        {user.suspension_reason && <div className="muted small">{user.suspension_reason}</div>}
        {open && (
          <>
            <QuotaEditor user={user} onChange={onChange} />
            {!remote && !user.deleted && user.user.id !== myId && !user.is_admin && <AccountAccess user={user} onChange={onChange} />}
            {user.is_admin && user.user.id !== myId && <p className="muted small">{t("admin.operatorRecoveryHint")}</p>}
            {!user.is_admin && (
              <div className="chips">
                {user.suspended ? (
                  <button type="button" className="secondary" disabled={busy} onClick={() => void run(async () => onChange(await unsuspendUser(api, user.user.id)))}>
                    {t("admin.unsuspend")}
                  </button>
                ) : (
                  <>
                    <input value={reason} maxLength={512} placeholder={t("moderation.reason")} onChange={(e) => setReason(e.target.value)} />
                    <button
                      type="button"
                      className="danger"
                      disabled={busy}
                      onClick={() => void run(async () => onChange(await suspendUser(api, user.user.id, reason.trim())))}
                    >
                      {t("admin.suspend")}
                    </button>
                  </>
                )}
              </div>
            )}
            {error && <p className="error small">{error}</p>}
          </>
        )}
      </div>
      <button type="button" className="secondary" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        {open ? t("admin.close") : t("admin.manage")}
      </button>
    </li>
  );
}

const FILTERS: AdminUserFilter[] = ["all", "local", "remote", "suspended"];

function Users() {
  const { t } = useTranslation();
  const api = useApi();
  const [query, setQuery] = useState("");
  const [search, setSearch] = useState("");
  const [filter, setFilter] = useState<AdminUserFilter>("all");
  const [users, setUsers] = useState<AdminUser[] | null>(null);
  const [hasMore, setHasMore] = useState(false);
  const { error, busy, run } = useAction();

  const load = (offset: number) =>
    void run(async () => {
      const page = await adminUsers(api, search, filter, offset);
      setUsers((list) => [...(offset ? (list ?? []) : []), ...page]);
      setHasMore(page.length === ADMIN_PAGE);
    });

  useEffect(() => {
    load(0);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, search, filter]);

  const submit = (e: FormEvent) => {
    e.preventDefault();
    const term = query.trim().toLowerCase();
    if (term === search) load(0);
    else setSearch(term);
  };

  return (
    <div className="stack">
      <form className="invite-code" onSubmit={submit}>
        <input value={query} placeholder={t("admin.searchPlaceholder")} onChange={(e) => setQuery(e.target.value)} />
        <select value={filter} aria-label={t("admin.filter.label")} onChange={(e) => setFilter(e.target.value as AdminUserFilter)}>
          {FILTERS.map((f) => (
            <option key={f} value={f}>
              {t(`admin.filter.${f}`)}
            </option>
          ))}
        </select>
        <button type="submit" disabled={busy}>
          {t("admin.search")}
        </button>
      </form>
      <p className="muted small">{t("admin.suspendHint")}</p>
      {error && <p className="error">{error}</p>}
      {users === null && !error && <p className="muted">{t("common.loading")}</p>}
      {users?.length === 0 && <p className="muted">{t("admin.noUsers")}</p>}
      <ul className="member-admin">
        {users?.map((u) => (
          <UserRow
            key={u.user.id}
            user={u}
            onChange={(updated) => setUsers((list) => (list ?? []).map((x) => (x.user.id === updated.user.id ? updated : x)))}
          />
        ))}
      </ul>
      {hasMore && (
        <button type="button" className="secondary" disabled={busy} onClick={() => load(users?.length ?? 0)}>
          {t("admin.more")}
        </button>
      )}
    </div>
  );
}

const AUDIT_PAGE = 50;

/** What operators of this server did, newest first. */
function OperatorAudit() {
  const { t, i18n } = useTranslation();
  const api = useApi();
  const [entries, setEntries] = useState<OperatorAuditEntry[] | null>(null);
  const [hasMore, setHasMore] = useState(false);
  const { error, busy, run } = useAction();
  const date = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "short", timeStyle: "short" });

  const load = (before?: string) =>
    void run(async () => {
      const page = await adminAuditLog(api, before);
      setEntries((list) => [...(before ? (list ?? []) : []), ...page]);
      setHasMore(page.length === AUDIT_PAGE);
    });

  useEffect(() => {
    load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);

  const detail = (e: OperatorAuditEntry) => {
    const d = e.details;
    if (e.action === "quota_set") {
      const quota = d.quota_bytes === "unlimited" ? t("admin.quotaUnlimited") : formatSize(Number(d.quota_bytes ?? 0));
      return `${d.user ?? ""} (${quota})`;
    }
    if (e.action === "user_branch_suspend") return `${d.user ?? ""} (${t("admin.audit.branchCount", { count: Number(d.count ?? 0) })})`;
    if (e.action === "member_invites_set")
      return d.enabled === "true" ? t("admin.audit.memberInvitesOn", { count: Number(d.max_open ?? 0) }) : t("admin.audit.memberInvitesOff");
    if (e.action === "public_directory_set")
      return d.enabled === "true" ? t("admin.audit.publicDirectoryOn") : t("admin.audit.memberInvitesOff");
    if (e.action === "report_resolve") return d.status ? t(`reports.status.${d.status}`, { defaultValue: d.status }) : "";
    return d.user ?? d.guild ?? "";
  };

  if (entries === null) return error ? <p className="error">{error}</p> : <p className="muted">{t("common.loading")}</p>;
  return (
    <div className="stack">
      {entries.length === 0 && <p className="muted">{t("audit.empty")}</p>}
      <ul className="audit-list">
        {entries.map((e) => (
          <li key={e.id}>
            <span className="muted small">{date.format(new Date(e.created_at))}</span>
            <span>
              <strong>{e.actor?.display_name ?? t("audit.unknownActor")}</strong>{" "}
              {t(`admin.audit.${e.action}`, { defaultValue: e.action })} <strong>{detail(e)}</strong>
              {e.details.reason && <span className="muted"> — {e.details.reason}</span>}
            </span>
          </li>
        ))}
      </ul>
      {error && <p className="error">{error}</p>}
      {hasMore && (
        <button type="button" className="secondary" disabled={busy} onClick={() => load(entries[entries.length - 1]?.id)}>
          {t("audit.more")}
        </button>
      )}
    </div>
  );
}

/** `YYYY-MM-DD` of a date in local time. */
function isoDay(d: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

/** Report and moderation numbers for a period, e.g. for DSA transparency reports. */
function Transparency() {
  const { t } = useTranslation();
  const api = useApi();
  const today = new Date();
  const yearAgo = new Date(today.getFullYear() - 1, today.getMonth(), today.getDate());
  const [from, setFrom] = useState(isoDay(yearAgo));
  const [to, setTo] = useState(isoDay(today));
  const [stats, setStats] = useState<ReportStats | null>(null);
  const { error, busy, run } = useAction();

  const load = () =>
    void run(async () => {
      // Whole days in local time; `to` is inclusive in the form.
      const end = new Date(`${to}T00:00:00`);
      end.setDate(end.getDate() + 1);
      setStats(await reportStats(api, new Date(`${from}T00:00:00`).toISOString(), end.toISOString()));
    });

  const download = () => {
    if (!stats) return;
    const blob = new Blob([JSON.stringify(stats, null, 2)], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `rookla-transparency-${from}-${to}.json`;
    a.click();
    URL.revokeObjectURL(url);
  };

  const actions = (map: Record<string, number>, prefix: string) =>
    Object.entries(map).map(([action, count]) => (
      <tr key={action}>
        <td>{t(`${prefix}.${action}`, { defaultValue: action })}</td>
        <td>{count}</td>
      </tr>
    ));

  return (
    <div className="stack">
      <p className="muted small">{t("admin.transparency.hint")}</p>
      <div className="row">
        <label>
          {t("admin.transparency.from")} <input type="date" value={from} max={to} onChange={(e) => setFrom(e.target.value)} />
        </label>
        <label>
          {t("admin.transparency.to")} <input type="date" value={to} min={from} onChange={(e) => setTo(e.target.value)} />
        </label>
        <button type="button" onClick={load} disabled={busy || !from || !to}>
          {t("admin.transparency.show")}
        </button>
        {stats && (
          <button type="button" className="secondary" onClick={download}>
            {t("admin.transparency.download")}
          </button>
        )}
      </div>
      {error && <p className="error">{error}</p>}
      {stats && (
        <>
          <table className="stats-table">
            <thead>
              <tr>
                <th>{t("admin.transparency.category")}</th>
                <th>{t("reports.status.open")}</th>
                <th>{t("reports.status.resolved")}</th>
                <th>{t("reports.status.dismissed")}</th>
              </tr>
            </thead>
            <tbody>
              {stats.categories.map((c) => (
                <tr key={c.category}>
                  <td>{t(`reports.categories.${c.category}`, { defaultValue: c.category })}</td>
                  <td>{c.open}</td>
                  <td>{c.resolved}</td>
                  <td>{c.dismissed}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {stats.categories.length === 0 && <p className="muted">{t("admin.transparency.noReports")}</p>}
          <p>
            {t("admin.transparency.escalated", { count: stats.escalated })}
            {stats.median_hours_to_decision !== null && (
              <> · {t("admin.transparency.median", { hours: stats.median_hours_to_decision.toFixed(1) })}</>
            )}
          </p>
          <table className="stats-table">
            <tbody>
              {actions(stats.guild_actions, "admin.transparency.actions")}
              {actions(stats.operator_actions, "admin.transparency.actions")}
            </tbody>
          </table>
          <p className="muted small">
            {stats.retention_days === null
              ? t("admin.transparency.keptForever")
              : t("admin.transparency.retention", { count: stats.retention_days })}
          </p>
        </>
      )}
    </div>
  );
}

/** Server operator tools; only offered to users the server marks as admin. */
export function AdminModal({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const [tab, setTab] = useState<Tab>("overview");
  const reviews = useOperatorReviews(useApi().serverName);
  return (
    <Modal title={t("admin.title")} onClose={onClose} wide>
      <div className="tabs" role="tablist" onKeyDown={onTabListKey}>
        {TABS.map((id) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={tab === id}
            tabIndex={tab === id ? 0 : -1}
            className={tab === id ? "active" : ""}
            onClick={() => setTab(id)}
          >
            {t(`admin.tabs.${id}`)}
            {id === "reports" && <ReviewBadge count={reviews} />}
          </button>
        ))}
      </div>
      <div className="stack">
        {tab === "overview" && <Overview />}
        {tab === "users" && <Users />}
        {tab === "invites" && <RegistrationInvites />}
        {tab === "guilds" && <Guilds />}
        {tab === "reports" && <Reports />}
        {tab === "audit" && <OperatorAudit />}
        {tab === "transparency" && <Transparency />}
      </div>
    </Modal>
  );
}
