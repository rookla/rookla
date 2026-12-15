import { useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import { hasPermission, Permission, type Channel, type OverwriteKind } from "../../api/types";
import { useChat, type ChannelEntry, type GuildEntry } from "../../store/chat";
import { useGuildMembers } from "../../store/hooks";
import { channelMove, sortCategories } from "../../store/layout";
import { useEnsureMembers } from "../../store/members";
import { filterMembers, MemberFilter, PICKER_MAX } from "../MemberFilter";
import { useApiFor } from "../../store/session";
import { errorText, Modal, onTabListKey } from "../common";
import { confirmDialog } from "../dialogs";
import { rankOf } from "../../roles";
import { OverwriteGrid } from "./PermissionControls";

type Tab = "overview" | "permissions";

function useAction() {
  const { t } = useTranslation();
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  async function run(fn: () => Promise<void>) {
    setBusy(true);
    setError(null);
    try {
      await fn();
    } catch (err) {
      setError(errorText(t, err));
    } finally {
      setBusy(false);
    }
  }
  return { error, busy, run };
}

/** Audio bitrates (kbps) to choose for a voice channel; 0 = the client default (48). */
const BITRATE_CHOICES = [0, 16, 24, 32, 64, 96, 128];

function applyChannel(channel: Channel, server: string) {
  // An overwrite edit can hide the channel from its editor; the server then
  // omits my_permissions, so check for undefined as well as null.
  if (channel.guild_id && channel.my_permissions == null) {
    useChat.getState().apply({ t: "CHANNEL_DELETE", d: { id: channel.id, guild_id: channel.guild_id } }, server);
    return;
  }
  useChat.getState().apply({ t: "CHANNEL_UPDATE", d: channel }, server);
}

function Overview({
  guild,
  channel,
  canManage,
  onClose,
}: {
  guild: GuildEntry;
  channel: ChannelEntry;
  canManage: boolean;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const api = useApiFor(channel.server);
  const [name, setName] = useState(channel.name ?? "");
  const [topic, setTopic] = useState(channel.topic ?? "");
  const [limit, setLimit] = useState(channel.user_limit ?? 0);
  const [bitrate, setBitrate] = useState(channel.bitrate ?? 0);
  const currentCategory = guild.categories.some((c) => c.id === channel.category_id) ? channel.category_id! : "";
  const [category, setCategory] = useState(currentCategory);
  const voice = channel.kind === "voice";
  const { error, busy, run } = useAction();

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    const patch = voice ? { name, topic, user_limit: limit, bitrate } : { name, topic };
    void run(async () => {
      applyChannel(await api.updateChannel(channel.id, patch), channel.server);
      if (category !== currentCategory) {
        // To the end of the chosen category.
        const placements = channelMove(guild, channel.id, { categoryId: category || null, beforeId: null });
        for (const c of await api.placeChannels(guild.id, placements)) applyChannel(c, channel.server);
      }
    });
  };

  const remove = () =>
    void run(async () => {
      const ok = await confirmDialog({
        title: t("settings.channel.delete"),
        message: t("settings.channel.confirmDelete", { name: channel.name }),
        confirmLabel: t("common.delete"),
        danger: true,
      });
      if (!ok) return;
      await api.deleteChannel(channel.id);
      useChat
        .getState()
        .apply({ t: "CHANNEL_DELETE", d: { id: channel.id, guild_id: channel.guild_id } }, channel.server);
      onClose();
    });

  return (
    <form className="stack" onSubmit={onSubmit}>
      <label>
        {t("modal.createChannel.name")}
        <input
          value={name}
          required
          maxLength={100}
          disabled={!canManage}
          onChange={(e) => setName(e.target.value.toLowerCase().replace(/\s+/g, "-"))}
        />
      </label>
      <label>
        {t("modal.createChannel.topic")}
        <input value={topic} maxLength={1024} disabled={!canManage} onChange={(e) => setTopic(e.target.value)} />
      </label>
      {(guild.categories.length > 0 || currentCategory) && (
        <label>
          {t("settings.channel.category")}
          <select value={category} disabled={!canManage} onChange={(e) => setCategory(e.target.value)}>
            <option value="">{t("settings.channel.noCategory")}</option>
            {sortCategories(guild.categories).map((c) => (
              <option key={c.id} value={c.id}>
                {c.name}
              </option>
            ))}
          </select>
        </label>
      )}
      {voice && (
        <label>
          {t("settings.channel.userLimit")}
          <span className="field-row">
            <input
              type="range"
              min={0}
              max={99}
              value={limit}
              disabled={!canManage}
              onChange={(e) => setLimit(Number(e.target.value))}
              aria-valuetext={limit ? String(limit) : t("settings.channel.noLimit")}
            />
            <span className="limit-value">{limit ? limit : t("settings.channel.noLimit")}</span>
          </span>
        </label>
      )}
      {voice && (
        <label>
          {t("settings.channel.bitrate")}
          <select value={bitrate} disabled={!canManage} onChange={(e) => setBitrate(Number(e.target.value))}>
            {(BITRATE_CHOICES.includes(bitrate) ? BITRATE_CHOICES : [...BITRATE_CHOICES, bitrate].sort((a, b) => a - b)).map((kbps) => (
              <option key={kbps} value={kbps}>
                {kbps ? t("settings.channel.kbps", { kbps }) : t("settings.channel.bitrateDefault")}
              </option>
            ))}
          </select>
          <span className="muted small">{t("settings.channel.bitrateHint")}</span>
        </label>
      )}
      {error && <p className="error">{error}</p>}
      {canManage && (
        <div className="actions">
          <button type="button" className="danger" onClick={remove} disabled={busy}>
            {t("settings.channel.delete")}
          </button>
          <button type="submit" disabled={busy || !name.trim()}>
            {t("common.save")}
          </button>
        </div>
      )}
    </form>
  );
}

function OverwriteEditor({
  channel,
  targetId,
  kind,
  initial,
  editable,
  myPerms,
}: {
  channel: ChannelEntry;
  targetId: string;
  kind: OverwriteKind;
  initial: { allow: string; deny: string };
  /** The target ranks below me. */
  editable: boolean;
  /** My permissions in this channel: only those bits can be changed. */
  myPerms: string;
}) {
  const { t } = useTranslation();
  const api = useApiFor(channel.server);
  const [value, setValue] = useState(initial);
  const { error, busy, run } = useAction();
  const exists = channel.overwrites?.some((o) => o.id === targetId) ?? false;
  const dirty = value.allow !== initial.allow || value.deny !== initial.deny;

  return (
    <div className="stack">
      <OverwriteGrid
        allow={value.allow}
        deny={value.deny}
        onChange={setValue}
        disabled={!editable}
        grantable={(name) => hasPermission(myPerms, Permission[name])}
      />
      {!editable && <p className="muted small">{t("settings.overwrite.aboveYou")}</p>}
      {error && <p className="error">{error}</p>}
      <div className="actions" hidden={!editable}>
        {exists && (
          <button
            type="button"
            className="secondary"
            disabled={busy}
            onClick={() =>
              void run(async () => applyChannel(await api.deleteOverwrite(channel.id, targetId), channel.server))
            }
          >
            {t("settings.overwrite.remove")}
          </button>
        )}
        <button
          type="button"
          disabled={busy || (exists && !dirty)}
          onClick={() =>
            void run(async () =>
              applyChannel(
                await api.setOverwrite(channel.id, targetId, kind, value.allow, value.deny),
                channel.server,
              ),
            )
          }
        >
          {t("common.save")}
        </button>
      </div>
    </div>
  );
}

function Permissions({ guild, channel }: { guild: GuildEntry; channel: ChannelEntry }) {
  const { t } = useTranslation();
  const members = useGuildMembers(guild.key) ?? [];
  const overwrites = channel.overwrites ?? [];
  const [filter, setFilter] = useState("");
  const myId = useChat((s) => s.meByServer[guild.server]?.id);
  const myRank = rankOf(guild, myId, guild.my_roles);
  const myPerms = channel.my_permissions ?? guild.my_permissions;
  // Roles and members ranked below me are the only possible targets.
  const below = (id: string, kind: OverwriteKind) => {
    if (kind === "role") return (guild.roles.find((r) => r.id === id)?.position ?? myRank) < myRank;
    const member = members.find((m) => m.user.id === id);
    return !!member && rankOf(guild, id, member.roles) < myRank;
  };
  // Large guilds: names of members with overwrites.
  useEnsureMembers(
    guild.key,
    overwrites.filter((o) => o.kind === "member").map((o) => o.id),
  );
  const [selected, setSelected] = useState<{ id: string; kind: OverwriteKind } | null>(
    () => (overwrites[0] ? { id: overwrites[0].id, kind: overwrites[0].kind } : { id: guild.id, kind: "role" }),
  );

  const label = (id: string, kind: OverwriteKind) =>
    kind === "role"
      ? (guild.roles.find((r) => r.id === id)?.name ?? "?")
      : (members.find((m) => m.user.id === id)?.user.display_name ?? "?");

  // Targets listed: existing overwrites plus the currently selected one.
  const listed = [...overwrites.map((o) => ({ id: o.id, kind: o.kind }))];
  if (selected && !listed.some((o) => o.id === selected.id)) listed.push(selected);

  const addable = [
    ...guild.roles
      .slice()
      .sort((a, b) => b.position - a.position)
      .filter((r) => below(r.id, "role"))
      .map((r) => ({ id: r.id, kind: "role" as const, name: r.name })),
    ...filterMembers(members, filter)
      .filter((m) => below(m.user.id, "member"))
      .sort((a, b) => a.user.display_name.localeCompare(b.user.display_name))
      .slice(0, PICKER_MAX)
      .map((m) => ({ id: m.user.id, kind: "member" as const, name: `@${m.user.display_name}` })),
  ].filter((x) => !listed.some((o) => o.id === x.id));

  const current = selected && overwrites.find((o) => o.id === selected.id);

  return (
    <div className="split">
      <div className="split-list">
        <ul className="channel-list">
          {listed.map((o) => (
            <li key={o.id}>
              <button
                type="button"
                className={o.id === selected?.id ? "active" : ""}
                onClick={() => setSelected(o)}
              >
                {o.kind === "member" ? "@" : ""}
                {label(o.id, o.kind)}
              </button>
            </li>
          ))}
        </ul>
        <MemberFilter guildKey={guild.key} value={filter} onChange={setFilter} />
        {addable.length > 0 && (
          <select
            value=""
            aria-label={t("settings.overwrite.add")}
            onChange={(e) => {
              const target = addable.find((x) => x.id === e.target.value);
              if (target) setSelected({ id: target.id, kind: target.kind });
            }}
          >
            <option value="">{t("settings.overwrite.add")}</option>
            {addable.map((x) => (
              <option key={x.id} value={x.id}>
                {x.name}
              </option>
            ))}
          </select>
        )}
      </div>
      <div className="split-detail">
        <p className="muted small">{t("settings.overwrite.hint")}</p>
        {selected && (
          <OverwriteEditor
            key={`${selected.id}:${current?.allow}:${current?.deny}`}
            channel={channel}
            targetId={selected.id}
            kind={selected.kind}
            initial={{ allow: current?.allow ?? "0", deny: current?.deny ?? "0" }}
            editable={below(selected.id, selected.kind)}
            myPerms={myPerms}
          />
        )}
      </div>
    </div>
  );
}

export function ChannelSettings({
  guildId,
  channelId,
  onClose,
}: {
  guildId: string;
  channelId: string;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const guild = useChat((s) => s.guilds[guildId]);
  const channel = guild?.channels.find((c) => c.key === channelId);
  const [tab, setTab] = useState<Tab>("overview");
  if (!guild || !channel) return null;

  const perms = channel.my_permissions ?? guild.my_permissions;
  const canManageChannel = hasPermission(perms, Permission.MANAGE_CHANNELS);
  const canManageRoles = hasPermission(guild.my_permissions, Permission.MANAGE_ROLES);
  const tabs: Tab[] = canManageRoles ? ["overview", "permissions"] : ["overview"];

  return (
    <Modal title={t("settings.channel.title", { name: channel.name })} onClose={onClose} wide>
      <div className="tabs" role="tablist" onKeyDown={onTabListKey}>
        {tabs.map((id) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={tab === id}
            tabIndex={tab === id ? 0 : -1}
            className={tab === id ? "active" : ""}
            onClick={() => setTab(id)}
          >
            {t(`settings.tabs.${id}`)}
          </button>
        ))}
      </div>
      {tab === "overview" && (
        <Overview guild={guild} channel={channel} canManage={canManageChannel} onClose={onClose} />
      )}
      {tab === "permissions" && <Permissions guild={guild} channel={channel} />}
    </Modal>
  );
}
