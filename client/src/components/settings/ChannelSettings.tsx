import { useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import { hasPermission, Permission } from "../../api/types";
import { useChat, type ChannelEntry, type GuildEntry } from "../../store/chat";
import { sortCategories } from "../../store/layout";
import { useApiFor } from "../../store/session";
import { Modal, onTabListKey } from "../common";
import { confirmDialog } from "../dialogs";
import { applyChannel, moveChannel } from "../moveChannel";
import { OverwritePanel, useAction } from "./OverwritePanel";
import { useEdits } from "./useEdits";

type Tab = "overview" | "permissions";

/** Audio bitrates (kbps) to choose for a voice channel; 0 = the client default (48). */
const BITRATE_CHOICES = [0, 16, 24, 32, 64, 96, 128];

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
  const currentCategory = guild.categories.some((c) => c.id === channel.category_id) ? channel.category_id! : "";
  const { values, changes, edit, done } = useEdits({
    name: channel.name ?? "",
    topic: channel.topic ?? "",
    user_limit: channel.user_limit ?? 0,
    bitrate: channel.bitrate ?? 0,
    category: currentCategory,
  });
  const { name, topic, user_limit: limit, bitrate, category } = values;
  const voice = channel.kind === "voice";
  const { error, busy, run } = useAction();

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    const { category: moved, ...patch } = changes;
    void run(async () => {
      if (Object.keys(patch).length) {
        applyChannel(await api.updateChannel(channel.id, patch), channel.server);
        done(patch);
      }
      if (moved !== undefined) {
        // To the end of the chosen category.
        await moveChannel(t, api, guild, channel.id, { categoryId: moved || null, beforeId: null });
        done({ category: moved });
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
          onChange={(e) => edit({ name: e.target.value.toLowerCase().replace(/\s+/g, "-") })}
        />
      </label>
      <label>
        {t("modal.createChannel.topic")}
        <input value={topic} maxLength={1024} disabled={!canManage} onChange={(e) => edit({ topic: e.target.value })} />
      </label>
      {(guild.categories.length > 0 || currentCategory) && (
        <label>
          {t("settings.channel.category")}
          <select value={category} disabled={!canManage} onChange={(e) => edit({ category: e.target.value })}>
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
              onChange={(e) => edit({ user_limit: Number(e.target.value) })}
              aria-valuetext={limit ? String(limit) : t("settings.channel.noLimit")}
            />
            <span className="limit-value">{limit ? limit : t("settings.channel.noLimit")}</span>
          </span>
        </label>
      )}
      {voice && (
        <label>
          {t("settings.channel.bitrate")}
          <select value={bitrate} disabled={!canManage} onChange={(e) => edit({ bitrate: Number(e.target.value) })}>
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
          <button type="submit" disabled={busy || !name.trim() || !Object.keys(changes).length}>
            {t("common.save")}
          </button>
        </div>
      )}
    </form>
  );
}

function Permissions({ guild, channel }: { guild: GuildEntry; channel: ChannelEntry }) {
  const { t } = useTranslation();
  const api = useApiFor(channel.server);
  const category = guild.categories.find((c) => c.id === channel.category_id);
  return (
    <OverwritePanel
      guild={guild}
      overwrites={channel.overwrites ?? []}
      inherited={category?.overwrites}
      myPerms={channel.my_permissions ?? guild.my_permissions}
      hint={
        category?.overwrites?.length
          ? t("settings.overwrite.inheritHint", { name: category.name })
          : t("settings.overwrite.hint")
      }
      onSave={async (id, kind, allow, deny) =>
        applyChannel(await api.setOverwrite(channel.id, id, kind, allow, deny), channel.server)
      }
      onRemove={async (id) => applyChannel(await api.deleteOverwrite(channel.id, id), channel.server)}
    />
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
