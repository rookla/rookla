import { useState } from "react";
import { useTranslation } from "react-i18next";

import { hasPermission, Permission, type Channel, type GuildDetail, type User } from "../api/types";
import { useChat } from "../store/chat";
import { useApi, useSession } from "../store/session";
import { Avatar, errorText } from "./common";
import { alertDialog, confirmDialog } from "./dialogs";
import { LanguageSwitcher } from "./LanguageSwitcher";
import { CreateChannelModal, InviteModal, NewDmModal } from "./modals/GuildModals";
import { ChannelSettings } from "./settings/ChannelSettings";
import { GuildSettings } from "./settings/GuildSettings";
import { AccountModal } from "./account/AccountModal";
import { AdminModal } from "./admin/AdminModal";
import { useAccount } from "../store/hooks";

/** The other participant(s) of a DM, as seen by `me`. */
export function dmTitle(channel: Channel, me: User | null): string {
  const others = (channel.recipients ?? []).filter((u) => u.id !== me?.id);
  return others.map((u) => u.display_name).join(", ") || "—";
}

function GuildChannels({ guild }: { guild: GuildDetail }) {
  const { t } = useTranslation();
  const api = useApi();
  const me = useChat((s) => s.me);
  const selected = useChat((s) => s.selection.channelId);
  const select = useChat((s) => s.select);
  const [modal, setModal] = useState<"channel" | "invite" | "settings" | null>(null);
  const [channelSettings, setChannelSettings] = useState<string | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const isOwner = me?.id === guild.owner_id;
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

  async function leaveOrDelete() {
    setMenuOpen(false);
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
      useChat.getState().apply({ t: "GUILD_DELETE", d: { id: guild.id } });
    } catch (err) {
      await alertDialog(t("common.error"), errorText(t, err));
    }
  }

  return (
    <>
      <header className="sidebar-header">
        <button type="button" className="guild-name" onClick={() => setMenuOpen(!menuOpen)} aria-expanded={menuOpen}>
          <span>{guild.name}</span>
          <span aria-hidden="true">▾</span>
        </button>
        {menuOpen && (
          <div className="menu" role="menu">
            {canInvite && (
              <button type="button" role="menuitem" onClick={() => (setMenuOpen(false), setModal("invite"))}>
                {t("sidebar.invite")}
              </button>
            )}
            {canManage && (
              <button type="button" role="menuitem" onClick={() => (setMenuOpen(false), setModal("channel"))}>
                {t("sidebar.createChannel")}
              </button>
            )}
            {canSettings && (
              <button type="button" role="menuitem" onClick={() => (setMenuOpen(false), setModal("settings"))}>
                {t("sidebar.settings")}
              </button>
            )}
            <button type="button" role="menuitem" className="danger" onClick={() => void leaveOrDelete()}>
              {isOwner ? t("sidebar.deleteGuild") : t("sidebar.leaveGuild")}
            </button>
          </div>
        )}
      </header>
      <div className="sidebar-section">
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
              +
            </button>
          )}
        </div>
        <ul className="channel-list">
          {guild.channels.map((c) => (
            <li key={c.id} className="channel-item">
              <button
                type="button"
                className={c.id === selected ? "active" : ""}
                onClick={() => select(guild.id, c.id)}
              >
                <span className="hash" aria-hidden="true">
                  #
                </span>
                {c.name}
              </button>
              {canEditChannel(c) && (
                <button
                  type="button"
                  className="icon-button channel-gear"
                  onClick={() => setChannelSettings(c.id)}
                  aria-label={t("settings.channel.open", { name: c.name })}
                  title={t("settings.channel.open", { name: c.name })}
                >
                  ⚙
                </button>
              )}
            </li>
          ))}
        </ul>
      </div>
      {modal === "channel" && <CreateChannelModal guildId={guild.id} onClose={() => setModal(null)} />}
      {modal === "invite" && <InviteModal guild={guild} onClose={() => setModal(null)} />}
      {modal === "settings" && <GuildSettings guildId={guild.id} onClose={() => setModal(null)} />}
      {channelSettings && (
        <ChannelSettings guildId={guild.id} channelId={channelSettings} onClose={() => setChannelSettings(null)} />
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
  const [open, setOpen] = useState(false);
  const list = Object.values(dms).sort((a, b) => (BigInt(a.id) < BigInt(b.id) ? 1 : -1));

  return (
    <>
      <header className="sidebar-header">
        <span className="guild-name static">{t("sidebar.directMessages")}</span>
      </header>
      <div className="sidebar-section">
        <button type="button" className="secondary full" onClick={() => setOpen(true)}>
          {t("sidebar.newDm")}
        </button>
        {list.length === 0 && <p className="muted small">{t("sidebar.noDms")}</p>}
        <ul className="channel-list">
          {list.map((c) => {
            const title = dmTitle(c, me);
            return (
              <li key={c.id}>
                <button
                  type="button"
                  className={c.id === selected ? "active" : ""}
                  onClick={() => select("@me", c.id)}
                >
                  <Avatar name={title} size={24} />
                  {title}
                </button>
              </li>
            );
          })}
        </ul>
      </div>
      {open && <NewDmModal onClose={() => setOpen(false)} />}
    </>
  );
}

export function Sidebar() {
  const { t } = useTranslation();
  const guildId = useChat((s) => s.selection.guildId);
  const guild = useChat((s) => (guildId === "@me" ? undefined : s.guilds[guildId]));
  const me = useChat((s) => s.me);
  const status = useSession((s) => s.status);
  const signOut = useSession((s) => s.signOut);
  const account = useAccount();
  const [panel, setPanel] = useState<"account" | "admin" | null>(null);

  return (
    <aside className="sidebar">
      {guild ? <GuildChannels guild={guild} /> : <DirectMessages />}
      <footer className="user-panel">
        {me && (
          <div className="user-info">
            <Avatar name={me.display_name} size={32} />
            <div>
              <div className="user-name">{me.display_name}</div>
              <div className="user-handle" title={me.handle}>
                {me.handle}
              </div>
            </div>
          </div>
        )}
        <div className={`connection status-${status}`}>{t(`status.${status}`)}</div>
        <div className="user-actions">
          <LanguageSwitcher />
          <button type="button" className="secondary" onClick={() => void signOut()}>
            {t("sidebar.logout")}
          </button>
        </div>
        <div className="user-actions">
          <button type="button" className="secondary" onClick={() => setPanel("account")}>
            {t("account.open")}
          </button>
          {account?.is_admin && (
            <button type="button" className="secondary" onClick={() => setPanel("admin")}>
              {t("admin.open")}
            </button>
          )}
        </div>
        {panel === "account" && <AccountModal onClose={() => setPanel(null)} />}
        {panel === "admin" && <AdminModal onClose={() => setPanel(null)} />}
      </footer>
    </aside>
  );
}
