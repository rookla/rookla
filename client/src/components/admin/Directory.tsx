import { useEffect, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import {
  ADMIN_PAGE,
  adminDeleteGuild,
  adminGuilds,
  adminOverview,
  publicDirectorySettings,
  setPublicDirectorySettings,
  type AdminGuild,
  type AdminOverview,
  type PublicDirectorySettings,
} from "../../api/moderation";
import { formatSize } from "../../store/files";
import { useApi } from "../../store/session";
import { Avatar } from "../common";
import { confirmDialog } from "../dialogs";
import { useAction } from "../useAction";

/** Totals for this server. */
export function Overview() {
  const { t, i18n } = useTranslation();
  const api = useApi();
  const [data, setData] = useState<AdminOverview | null>(null);
  const { error, run } = useAction();
  const num = new Intl.NumberFormat(i18n.resolvedLanguage);

  useEffect(() => {
    void run(async () => setData(await adminOverview(api)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);

  if (!data) return error ? <p className="error">{error}</p> : <p className="muted">{t("common.loading")}</p>;
  const tiles: [string, string][] = [
    [t("admin.overview.localUsers"), num.format(data.local_users)],
    [t("admin.overview.remoteUsers"), num.format(data.remote_users)],
    [t("admin.overview.suspendedUsers"), num.format(data.suspended_users)],
    [t("admin.overview.guilds"), num.format(data.guilds)],
    [t("admin.overview.channels"), num.format(data.channels)],
    [t("admin.overview.messages"), num.format(data.messages)],
    [t("admin.overview.storage"), formatSize(data.storage_used_bytes)],
  ];
  return (
    <div className="admin-tiles">
      {tiles.map(([label, value]) => (
        <div key={label} className="admin-tile">
          <div className="admin-tile-value">{value}</div>
          <div className="muted small">{label}</div>
        </div>
      ))}
    </div>
  );
}

function GuildRow({ guild, onDeleted }: { guild: AdminGuild; onDeleted: () => void }) {
  const { t, i18n } = useTranslation();
  const api = useApi();
  const { error, busy, run } = useAction();
  const date = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "medium" });
  const num = new Intl.NumberFormat(i18n.resolvedLanguage);

  const remove = () =>
    void run(async () => {
      const ok = await confirmDialog({
        title: t("admin.guilds.deleteTitle"),
        message: t("admin.guilds.deleteMessage", { name: guild.name, count: guild.member_count }),
        confirmLabel: t("admin.guilds.delete"),
        danger: true,
      });
      if (!ok) return;
      await adminDeleteGuild(api, guild.id);
      onDeleted();
    });

  return (
    <li>
      <div className="admin-guild-icon" aria-hidden>
        {guild.name.trim().charAt(0).toUpperCase() || "?"}
      </div>
      <div className="member-admin-body">
        <div className="user-name">{guild.name}</div>
        <div className="muted small admin-owner">
          {t("admin.guilds.owner")} <Avatar name={guild.owner.display_name} user={guild.owner} size={16} /> {guild.owner.display_name}{" "}
          <span>{guild.owner.handle}</span>
        </div>
        <div className="muted small">
          {[
            t("admin.guilds.members", { count: guild.member_count, formatted: num.format(guild.member_count) }),
            guild.remote_member_count > 0 && t("admin.guilds.remote", { count: guild.remote_member_count }),
            t("admin.guilds.channels", { count: guild.channel_count }),
            t("admin.guilds.messages", { count: guild.message_count, formatted: num.format(guild.message_count) }),
            formatSize(guild.storage_used_bytes),
          ]
            .filter(Boolean)
            .join(" · ")}
        </div>
        <div className="muted small">
          {t("admin.guilds.created", { date: date.format(new Date(guild.created_at)) })}
          {" · "}
          {guild.last_message_at
            ? t("admin.guilds.lastActive", { date: date.format(new Date(guild.last_message_at)) })
            : t("admin.guilds.noMessages")}
        </div>
        {error && <p className="error small">{error}</p>}
      </div>
      <button type="button" className="danger" disabled={busy} onClick={remove}>
        {t("admin.guilds.delete")}
      </button>
    </li>
  );
}

/** Operators turn the directory of public communities on or off. */
function PublicDirectoryForm() {
  const { t } = useTranslation();
  const api = useApi();
  const [settings, setSettings] = useState<PublicDirectorySettings | null>(null);
  const { error, busy, run } = useAction();

  useEffect(() => {
    void run(async () => setSettings(await publicDirectorySettings(api)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);

  if (!settings) return error ? <p className="error">{error}</p> : null;
  return (
    <div className="stack">
      <h3>{t("admin.publicDirectory.title")}</h3>
      <label className="check-row">
        <input
          type="checkbox"
          checked={settings.enabled}
          disabled={busy}
          onChange={(e) => {
            const enabled = e.target.checked;
            void run(async () => setSettings(await setPublicDirectorySettings(api, { enabled })));
          }}
        />
        <span>{t("admin.publicDirectory.enable")}</span>
      </label>
      <p className="muted small">{t("admin.publicDirectory.hint")}</p>
      {error && <p className="error small">{error}</p>}
    </div>
  );
}

/** Communities hosted on this server. */
export function Guilds() {
  const { t } = useTranslation();
  const api = useApi();
  const [query, setQuery] = useState("");
  const [search, setSearch] = useState("");
  const [guilds, setGuilds] = useState<AdminGuild[] | null>(null);
  const [hasMore, setHasMore] = useState(false);
  const { error, busy, run } = useAction();

  const load = (offset: number) =>
    void run(async () => {
      const page = await adminGuilds(api, search, offset);
      setGuilds((list) => [...(offset ? (list ?? []) : []), ...page]);
      setHasMore(page.length === ADMIN_PAGE);
    });

  useEffect(() => {
    load(0);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, search]);

  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (query.trim() === search) load(0);
    else setSearch(query.trim());
  };

  return (
    <div className="stack">
      <PublicDirectoryForm />
      <form className="invite-code" onSubmit={submit}>
        <input value={query} placeholder={t("admin.guilds.searchPlaceholder")} onChange={(e) => setQuery(e.target.value)} />
        <button type="submit" disabled={busy}>
          {t("admin.search")}
        </button>
      </form>
      <p className="muted small">{t("admin.guilds.hint")}</p>
      {error && <p className="error">{error}</p>}
      {guilds === null && !error && <p className="muted">{t("common.loading")}</p>}
      {guilds?.length === 0 && <p className="muted">{t("admin.guilds.none")}</p>}
      <ul className="member-admin">
        {guilds?.map((g) => (
          <GuildRow key={g.id} guild={g} onDeleted={() => setGuilds((list) => (list ?? []).filter((x) => x.id !== g.id))} />
        ))}
      </ul>
      {hasMore && (
        <button type="button" className="secondary" disabled={busy} onClick={() => load(guilds?.length ?? 0)}>
          {t("admin.more")}
        </button>
      )}
    </div>
  );
}
