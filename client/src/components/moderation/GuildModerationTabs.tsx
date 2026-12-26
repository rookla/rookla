import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import {
  auditLog,
  escalateGuildReport,
  guildReports,
  listBans,
  listInvites,
  resolveGuildReport,
  unban,
  withdrawInvite,
  type AuditLogEntry,
  type Ban,
  type Report,
  type ReportStatus,
} from "../../api/moderation";
import { formatInvite } from "../../api/invites";
import type { GuildInvite } from "../../api/types";
import type { GuildEntry } from "../../store/chat";
import { useGuildMembers } from "../../store/hooks";
import { useEnsureMembers } from "../../store/members";
import { useApiFor } from "../../store/session";
import { Avatar } from "../common";
import { useAction } from "../useAction";
import { ReportList } from "./ReportList";

export function ReportsTab({ guild }: { guild: GuildEntry }) {
  const { t } = useTranslation();
  const api = useApiFor(guild.server);
  const [status, setStatus] = useState<ReportStatus>("open");
  const [reports, setReports] = useState<Report[] | null>(null);
  const { error, run } = useAction();

  const load = useCallback(
    () => void run(async () => setReports(await guildReports(api, guild.id, status))),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [api, guild.id, status],
  );
  useEffect(load, [load]);

  const replace = (updated: Report) =>
    setReports((list) => (list ?? []).map((r) => (r.id === updated.id ? updated : r)));

  return (
    <div className="stack">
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
          onResolve={async (r, req) => replace(await resolveGuildReport(api, guild.id, r.id, req))}
          onEscalate={async (r) => replace(await escalateGuildReport(api, guild.id, r.id))}
        />
      )}
    </div>
  );
}

export function BansTab({ guild }: { guild: GuildEntry }) {
  const { t, i18n } = useTranslation();
  const api = useApiFor(guild.server);
  const [bans, setBans] = useState<Ban[] | null>(null);
  const { error, busy, run } = useAction();
  const date = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "short" });

  useEffect(() => {
    void run(async () => setBans(await listBans(api, guild.id)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, guild.id]);

  if (bans === null) return error ? <p className="error">{error}</p> : <p className="muted">{t("common.loading")}</p>;
  return (
    <div className="stack">
      {error && <p className="error">{error}</p>}
      {bans.length === 0 && <p className="muted">{t("moderation.noBans")}</p>}
      <ul className="member-admin">
        {bans.map((b) => (
          <li key={b.user.id}>
            <Avatar name={b.user.display_name} user={b.user} size={32} />
            <div className="member-admin-body">
              <div className="user-name">
                {b.user.display_name} <span className="muted small">{b.user.handle}</span>
              </div>
              <div className="muted small">
                {date.format(new Date(b.created_at))}
                {b.reason && ` · ${b.reason}`}
              </div>
            </div>
            <button
              type="button"
              className="secondary"
              disabled={busy}
              onClick={() =>
                void run(async () => {
                  await unban(api, guild.id, b.user.id);
                  setBans((list) => (list ?? []).filter((x) => x.user.id !== b.user.id));
                })
              }
            >
              {t("moderation.unban")}
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}

/** Invite links that still work, with who created them. */
export function InvitesTab({ guild }: { guild: GuildEntry }) {
  const { t, i18n } = useTranslation();
  const api = useApiFor(guild.server);
  const [invites, setInvites] = useState<GuildInvite[] | null>(null);
  const { error, busy, run } = useAction();
  const date = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "short", timeStyle: "short" });

  useEffect(() => {
    void run(async () => setInvites(await listInvites(api, guild.id)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, guild.id]);

  if (invites === null) return error ? <p className="error">{error}</p> : <p className="muted">{t("common.loading")}</p>;
  return (
    <div className="stack">
      {error && <p className="error">{error}</p>}
      {invites.length === 0 && <p className="muted">{t("admin.invites.none")}</p>}
      <ul className="member-admin">
        {invites.map((inv) => (
          <li key={inv.code}>
            <div className="member-admin-body">
              <code>{formatInvite(inv.code, guild.server)}</code>
              <div className="muted small">
                {inv.max_uses === null
                  ? t("admin.invites.usedUnlimited", { uses: inv.uses })
                  : t("admin.invites.used", { uses: inv.uses, max: inv.max_uses })}
                {inv.expires_at && ` · ${t("admin.invites.expiresAt", { date: date.format(new Date(inv.expires_at)) })}`}
                {` · ${t("admin.invites.by", { name: inv.creator.display_name })}`}
              </div>
            </div>
            <button
              type="button"
              className="secondary"
              disabled={busy}
              onClick={() =>
                void run(async () => {
                  await withdrawInvite(api, inv.code);
                  setInvites((list) => (list ?? []).filter((x) => x.code !== inv.code));
                })
              }
            >
              {t("account.invites.withdraw")}
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}

export function AuditLogTab({ guild }: { guild: GuildEntry }) {
  const { t, i18n } = useTranslation();
  const api = useApiFor(guild.server);
  const members = useGuildMembers(guild.key) ?? [];
  const [entries, setEntries] = useState<AuditLogEntry[] | null>(null);
  const [hasMore, setHasMore] = useState(true);
  const { error, busy, run } = useAction();
  const date = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "short", timeStyle: "short" });

  const loadMore = (before?: string) =>
    void run(async () => {
      const page = await auditLog(api, guild.id, before);
      setEntries((list) => [...(before ? (list ?? []) : []), ...page]);
      setHasMore(page.length === 50);
    });

  useEffect(() => {
    loadMore();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, guild.id]);

  useEnsureMembers(
    guild.key,
    [...new Set((entries ?? []).map((e) => e.target_id).filter((id): id is string => !!id))].sort(),
  );

  const targetName = (e: AuditLogEntry) => {
    // Message and report ids mean nothing to people.
    if (!e.target_id || e.action === "message_delete" || e.action === "report_resolve") return "";
    const member = members.find((m) => m.user.id === e.target_id);
    if (member) return member.user.display_name;
    const role = guild.roles.find((r) => r.id === e.target_id);
    if (role) return role.name;
    const channel = guild.channels.find((c) => c.id === e.target_id);
    if (channel) return `#${channel.name}`;
    return e.details.name ?? e.target_id;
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
              {t(`audit.actions.${e.action}`, { defaultValue: e.action })} <strong>{targetName(e)}</strong>
              {e.details.reason && <span className="muted"> — {e.details.reason}</span>}
            </span>
          </li>
        ))}
      </ul>
      {error && <p className="error">{error}</p>}
      {hasMore && entries.length > 0 && (
        <button type="button" className="secondary" disabled={busy} onClick={() => loadMore(entries[entries.length - 1]?.id)}>
          {t("audit.more")}
        </button>
      )}
    </div>
  );
}
