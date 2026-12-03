import { useState } from "react";
import { useTranslation } from "react-i18next";

import { hasPermission, Permission, type Channel, type User } from "../api/types";
import { channelPrefs, keyOf, serverOf, unreadView, useChat, type GuildEntry, type Key } from "../store/chat";
import { NotificationSettingsModal } from "./NotificationSettings";
import { useApiFor, useSession } from "../store/session";
import { Avatar, errorText } from "./common";
import { alertDialog, confirmDialog } from "./dialogs";
import { CreateChannelModal, InviteModal, NewDmModal } from "./modals/GuildModals";
import { ChannelSettings } from "./settings/ChannelSettings";
import { GuildSettings } from "./settings/GuildSettings";
import { AccountModal, type AccountTab } from "./account/AccountModal";
import { AdminModal } from "./admin/AdminModal";
import { useAccount } from "../store/hooks";
import { VoiceChannelList, VoicePanel } from "./voice/Voice";
import { MentionBadge } from "./GuildRail";
import { MyAvatar, PresenceAvatar, StatusDot } from "./Presence";
import { effectiveStatus, MY_STATUSES, usePresence } from "../store/presence";
import { useMenu } from "./Menu";
import { Icon } from "./icons";

/** Unread flag and mention count of one channel. */
/** Unread flag (unless muted), mention count and muted flag of a channel. */
function useChannelUnread(key: Key): { unread: boolean; mentions: number; muted: boolean } {
  const unread = useChat((s) => unreadView(s, key).unread);
  const mentions = useChat((s) => unreadView(s, key).mentions);
  const muted = useChat((s) => channelPrefs(s, key).muted);
  return { unread, mentions, muted };
}

function MutedIcon() {
  const { t } = useTranslation();
  return (
    <span className="muted-icon" title={t("notifications.muted")} aria-label={t("notifications.muted")}>
      <Icon name="bellOff" size={14} />
    </span>
  );
}

function TextChannelButton({
  channelKey,
  name,
  active,
  onSelect,
}: {
  channelKey: Key;
  name: string;
  active: boolean;
  onSelect: () => void;
}) {
  const { t } = useTranslation();
  const { unread, mentions, muted } = useChannelUnread(channelKey);
  return (
    <button
      type="button"
      className={`${active ? "active" : ""} ${unread ? "unread" : ""}`}
      aria-current={active ? "page" : undefined}
      aria-label={unread ? `${name} (${t("unread.unread")})` : undefined}
      onClick={onSelect}
    >
      <span className="hash" aria-hidden="true">
        <Icon name="hash" size={16} />
      </span>
      <span className="channel-name">{name}</span>
      {muted && <MutedIcon />}
      <MentionBadge count={mentions} />
    </button>
  );
}

function DmButton({
  channelKey,
  title,
  peer,
  active,
  onSelect,
}: {
  channelKey: Key;
  title: string;
  /** The other participant, for the avatar. */
  peer?: User;
  active: boolean;
  onSelect: () => void;
}) {
  const { t } = useTranslation();
  const { unread, mentions, muted } = useChannelUnread(channelKey);
  return (
    <button
      type="button"
      className={`${active ? "active" : ""} ${unread ? "unread" : ""}`}
      aria-current={active ? "page" : undefined}
      aria-label={unread ? `${title} (${t("unread.unread")})` : undefined}
      onClick={onSelect}
    >
      <PresenceAvatar server={serverOf(channelKey)} name={title} user={peer} size={24} />
      <span className="channel-name">{title}</span>
      {muted && <MutedIcon />}
      <MentionBadge count={mentions} />
    </button>
  );
}

/** The other participant(s) of a DM, as seen by `me` (compared by handle,
 * because user ids differ between servers). */
export function dmTitle(channel: Channel, me: User | null): string {
  const others = (channel.recipients ?? []).filter((u) => u.handle !== me?.handle);
  return others.map((u) => u.display_name).join(", ") || "—";
}

function GuildChannels({ guild }: { guild: GuildEntry }) {
  const { t } = useTranslation();
  const api = useApiFor(guild.server);
  const myId = useChat((s) => s.meByServer[guild.server]?.id);
  const homeServer = useChat((s) => s.homeServer);
  const selected = useChat((s) => s.selection.channelId);
  const select = useChat((s) => s.select);
  const [modal, setModal] = useState<"channel" | "voice" | "invite" | "settings" | "notifications" | null>(null);
  const [channelSettings, setChannelSettings] = useState<string | null>(null);
  const menu = useMenu();
  const isOwner = myId === guild.owner_id;
  const canManage = hasPermission(guild.my_permissions, Permission.MANAGE_CHANNELS);
  const canInvite = hasPermission(guild.my_permissions, Permission.CREATE_INVITE);
  const canSettings =
    hasPermission(guild.my_permissions, Permission.MANAGE_GUILD) ||
    hasPermission(guild.my_permissions, Permission.MANAGE_ROLES) ||
    hasPermission(guild.my_permissions, Permission.MANAGE_MESSAGES) ||
    hasPermission(guild.my_permissions, Permission.BAN_MEMBERS);
  const canEditChannel = (c: Channel) =>
    hasPermission(c.my_permissions ?? guild.my_permissions, Permission.MANAGE_CHANNELS) ||
    hasPermission(guild.my_permissions, Permission.MANAGE_ROLES);
  const textChannels = guild.channels.filter((c) => c.kind !== "voice");
  const voiceChannels = guild.channels.filter((c) => c.kind === "voice");
  const gear = (c: (typeof guild.channels)[number]) =>
    canEditChannel(c) && (
      <button
        type="button"
        className="icon-button channel-gear"
        onClick={() => setChannelSettings(c.key)}
        aria-label={t("settings.channel.open", { name: c.name })}
        title={t("settings.channel.open", { name: c.name })}
      >
        ⚙
      </button>
    );

  async function leaveOrDelete() {
    menu.close(false);
    const label = isOwner ? t("sidebar.deleteGuild") : t("sidebar.leaveGuild");
    const ok = await confirmDialog({
      title: label,
      message: t(isOwner ? "sidebar.confirmDelete" : "sidebar.confirmLeave", { name: guild.name }),
      confirmLabel: label,
      danger: true,
    });
    if (!ok) return;
    try {
      if (isOwner) await api.deleteGuild(guild.id);
      else await api.leaveGuild(guild.id);
      useChat.getState().apply({ t: "GUILD_DELETE", d: { id: guild.id } }, guild.server);
    } catch (err) {
      await alertDialog(t("common.error"), errorText(t, err));
    }
  }

  return (
    <>
      <header className="sidebar-header">
        <button type="button" className="guild-name" {...menu.triggerProps}>
          <span className="guild-title">
            <span>{guild.name}</span>
            {guild.server !== homeServer && <span className="muted small">{guild.server}</span>}
          </span>
          <Icon name="chevronDown" size={16} />
        </button>
        {menu.open && (
          <div className="menu" {...menu.menuProps}>
            {canInvite && (
              <button type="button" role="menuitem" onClick={() => (menu.close(false), setModal("invite"))}>
                {t("sidebar.invite")}
              </button>
            )}
            {canManage && (
              <button type="button" role="menuitem" onClick={() => (menu.close(false), setModal("channel"))}>
                {t("sidebar.createChannel")}
              </button>
            )}
            {canSettings && (
              <button type="button" role="menuitem" onClick={() => (menu.close(false), setModal("settings"))}>
                {t("sidebar.settings")}
              </button>
            )}
            <button type="button" role="menuitem" onClick={() => (menu.close(false), setModal("notifications"))}>
              {t("notifications.settings")}
            </button>
            <button type="button" role="menuitem" className="danger" onClick={() => void leaveOrDelete()}>
              {isOwner ? t("sidebar.deleteGuild") : t("sidebar.leaveGuild")}
            </button>
          </div>
        )}
      </header>
      <div className="sidebar-section text-section">
        <div className="section-title">
          <span>{t("sidebar.textChannels")}</span>
          {canManage && (
            <button
              type="button"
              className="icon-button"
              onClick={() => setModal("channel")}
              aria-label={t("sidebar.createChannel")}
              title={t("sidebar.createChannel")}
            >
              <Icon name="plus" size={16} />
            </button>
          )}
        </div>
        <ul className="channel-list">
          {textChannels.map((c) => (
            <li key={c.key} className="channel-item">
              <TextChannelButton
                channelKey={c.key}
                name={c.name ?? ""}
                active={c.key === selected}
                onSelect={() => select(guild.key, c.key)}
              />
              {gear(c)}
            </li>
          ))}
        </ul>
      </div>
      {(voiceChannels.length > 0 || canManage) && (
        <div className="sidebar-section voice-section">
          <div className="section-title">
            <span>{t("sidebar.voiceChannels")}</span>
            {canManage && (
              <button
                type="button"
                className="icon-button"
                onClick={() => setModal("voice")}
                aria-label={t("sidebar.createVoiceChannel")}
                title={t("sidebar.createVoiceChannel")}
              >
                <Icon name="plus" size={16} />
              </button>
            )}
          </div>
          <VoiceChannelList guild={guild} channels={voiceChannels} renderGear={gear} />
        </div>
      )}
      {(modal === "channel" || modal === "voice") && (
        <CreateChannelModal
          guildId={guild.key}
          kind={modal === "voice" ? "voice" : "text"}
          onClose={() => setModal(null)}
        />
      )}
      {modal === "invite" && <InviteModal guild={guild} onClose={() => setModal(null)} />}
      {modal === "notifications" && (
        <NotificationSettingsModal targetKey={guild.key} onClose={() => setModal(null)} />
      )}
      {modal === "settings" && <GuildSettings guildId={guild.key} onClose={() => setModal(null)} />}
      {channelSettings && (
        <ChannelSettings guildId={guild.key} channelId={channelSettings} onClose={() => setChannelSettings(null)} />
      )}
    </>
  );
}

function DirectMessages() {
  const { t } = useTranslation();
  const dms = useChat((s) => s.dms);
  const me = useChat((s) => s.me);
  const selected = useChat((s) => s.selection.channelId);
  const select = useChat((s) => s.select);
  const remoteDms = useChat((s) => s.remoteDms);
  const connectRemote = useSession((s) => s.connectRemote);
  const [open, setOpen] = useState(false);
  const list = Object.values(dms).sort((a, b) => (BigInt(a.id) < BigInt(b.id) ? 1 : -1));
  const pending = remoteDms.filter((d) => !(keyOf(d.server, d.channel_id) in dms));

  async function openPending(server: string, channelId: string) {
    try {
      await connectRemote(server);
      select("@me", keyOf(server, channelId));
    } catch (err) {
      await alertDialog(t("common.error"), errorText(t, err));
    }
  }

  return (
    <>
      <header className="sidebar-header">
        <span className="guild-name static">{t("sidebar.directMessages")}</span>
      </header>
      <div className="sidebar-section">
        <button type="button" className="secondary full" onClick={() => setOpen(true)}>
          {t("sidebar.newDm")}
        </button>
        {list.length === 0 && pending.length === 0 && <p className="muted small">{t("sidebar.noDms")}</p>}
        <ul className="channel-list">
          {list.map((c) => {
            const title = dmTitle(c, me);
            return (
              <li key={c.key}>
                <DmButton
                  channelKey={c.key}
                  title={title}
                  peer={c.recipients?.find((u) => u.handle !== me?.handle)}
                  active={c.key === selected}
                  onSelect={() => select("@me", c.key)}
                />
              </li>
            );
          })}
          {pending.map((d) => (
            <li key={keyOf(d.server, d.channel_id)}>
              <button
                type="button"
                title={t("sidebar.remoteDm", { server: d.server })}
                onClick={() => void openPending(d.server, d.channel_id)}
              >
                <Avatar name={d.with_display_name} size={24} />
                {d.with_display_name}
                <span className="muted small">{t("common.loading")}</span>
              </button>
            </li>
          ))}
        </ul>
      </div>
      {open && <NewDmModal onClose={() => setOpen(false)} />}
    </>
  );
}

/** Other servers that can't be reached right now. */
function RemoteFailures() {
  const { t } = useTranslation();
  const failures = useSession((s) => s.remoteFailures);
  const retry = useSession((s) => s.retryRemote);
  const entries = Object.entries(failures);
  if (!entries.length) return null;
  return (
    <ul className="remote-failures">
      {entries.map(([server, f]) => (
        <li key={server} className="connection status-closed" title={f.message}>
          {f.retryAt === null ? t("status.remoteGaveUp", { server }) : t("status.remoteRetrying", { server })}{" "}
          <button type="button" className="link-button" onClick={() => retry(server)}>
            {t("status.retryNow")}
          </button>
        </li>
      ))}
    </ul>
  );
}

/** Avatar, name and address; opens status, profile and account actions. */
function UserPanel() {
  const { t } = useTranslation();
  const me = useChat((s) => s.me);
  const status = useSession((s) => s.status);
  const signOut = useSession((s) => s.signOut);
  const account = useAccount();
  const pref = usePresence((s) => s.pref);
  const away = usePresence((s) => s.away);
  const setPref = usePresence((s) => s.setPref);
  const [panel, setPanel] = useState<{ kind: "account"; tab: AccountTab } | { kind: "admin" } | null>(null);
  const menu = useMenu();
  const shown = effectiveStatus(pref, away);

  const open = (next: NonNullable<typeof panel>) => {
    menu.close(false);
    setPanel(next);
  };

  return (
    <footer className="user-panel">
      <RemoteFailures />
      {status !== "connected" && <div className={`connection status-${status}`}>{t(`status.${status}`)}</div>}
      {me && (
        <div className="user-bar">
          <button
            type="button"
            className="user-info"
            {...menu.triggerProps}
            aria-label={t("userMenu.open", { name: me.display_name, status: t(`presence.${shown === "invisible" ? "offline" : shown}`) })}
          >
            <MyAvatar user={me} size={32} />
            <span className="user-text">
              <span className="user-name">{me.display_name}</span>
              <span className="user-handle" title={me.handle}>
                {me.handle}
              </span>
            </span>
          </button>
          <button
            type="button"
            className="icon-button"
            onClick={() => open({ kind: "account", tab: "profile" })}
            aria-label={t("userMenu.settings")}
            title={t("userMenu.settings")}
          >
            ⚙
          </button>
        </div>
      )}
      {menu.open && (
        <div className="menu user-menu" {...menu.menuProps}>
          <div className="menu-heading muted small">{t("presence.label")}</div>
          {MY_STATUSES.map((s) => (
            <button
              key={s}
              type="button"
              role="menuitemradio"
              data-menu-item
              aria-checked={pref === s}
              className={pref === s ? "status-choice selected" : "status-choice"}
              onClick={() => {
                setPref(s);
                menu.close();
              }}
            >
              <StatusDot status={s === "invisible" ? "offline" : s} />
              <span>{t(`presence.choice.${s}`)}</span>
            </button>
          ))}
          <div className="menu-separator" role="separator" />
          <button type="button" role="menuitem" onClick={() => open({ kind: "account", tab: "profile" })}>
            {t("userMenu.profile")}
          </button>
          <button type="button" role="menuitem" onClick={() => open({ kind: "account", tab: "appearance" })}>
            {t("userMenu.appearance")}
          </button>
          <button type="button" role="menuitem" onClick={() => open({ kind: "account", tab: "privacy" })}>
            {t("userMenu.settings")}
          </button>
          {account?.is_admin && (
            <button type="button" role="menuitem" onClick={() => open({ kind: "admin" })}>
              {t("admin.open")}
            </button>
          )}
          <div className="menu-separator" role="separator" />
          <button
            type="button"
            role="menuitem"
            className="danger"
            onClick={() => {
              menu.close(false);
              void signOut();
            }}
          >
            {t("sidebar.logout")}
          </button>
        </div>
      )}
      {panel?.kind === "account" && <AccountModal initialTab={panel.tab} onClose={() => setPanel(null)} />}
      {panel?.kind === "admin" && <AdminModal onClose={() => setPanel(null)} />}
    </footer>
  );
}

export function Sidebar() {
  const guildId = useChat((s) => s.selection.guildId);
  const guild = useChat((s) => (guildId === "@me" ? undefined : s.guilds[guildId]));

  return (
    <aside className="sidebar">
      {guild ? <GuildChannels guild={guild} /> : <DirectMessages />}
      <VoicePanel />
      <UserPanel />
    </aside>
  );
}
