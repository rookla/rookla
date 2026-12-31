// The guild's actions (invite, create channel or category, settings,
// notifications, leave/delete), shared by the sidebar header's menu and the
// guild rail's right-click menu, plus the dialogs they open.

import { useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

import { hasPermission, Permission } from "../api/types";
import { useChat, type GuildEntry } from "../store/chat";
import { useGuildReviews } from "../store/reviews";
import { useApiFor } from "../store/session";
import { errorText } from "./common";
import { alertDialog, confirmDialog } from "./dialogs";
import { CreateCategoryModal, CreateChannelModal, InviteModal } from "./modals/GuildModals";
import { NotificationSettingsModal } from "./NotificationSettings";
import { ReviewBadge } from "./ReviewBadge";
import { GuildSettings } from "./settings/GuildSettings";

export type GuildModal =
  | { kind: "channel"; channelKind: "text" | "voice"; categoryId: string | null }
  | { kind: "category" }
  | { kind: "invite" }
  | { kind: "settings"; tab?: "reports" }
  | { kind: "notifications" };

/** What the user may do in a guild. */
export function guildAbilities(guild: GuildEntry, myId: string | undefined) {
  const p = guild.my_permissions;
  return {
    isOwner: myId === guild.owner_id,
    canManageChannels: hasPermission(p, Permission.MANAGE_CHANNELS),
    canInvite: hasPermission(p, Permission.CREATE_INVITE),
    canSettings:
      hasPermission(p, Permission.MANAGE_GUILD) ||
      hasPermission(p, Permission.MANAGE_ROLES) ||
      hasPermission(p, Permission.MANAGE_MESSAGES) ||
      hasPermission(p, Permission.BAN_MEMBERS),
  };
}

/** Asks, then leaves the guild (or deletes it, for the owner). */
function useLeaveOrDelete(guild: GuildEntry) {
  const { t } = useTranslation();
  const api = useApiFor(guild.server);
  const myId = useChat((s) => s.meByServer[guild.server]?.id);
  const { isOwner } = guildAbilities(guild, myId);
  return async () => {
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
  };
}

/**
 * The menu items (`role="menuitem"` buttons). `close` runs before the
 * chosen action; `open` shows one of the dialogs.
 */
export function GuildMenuItems({
  guild,
  close,
  open,
}: {
  guild: GuildEntry;
  close: () => void;
  open: (modal: GuildModal) => void;
}) {
  const { t } = useTranslation();
  const myId = useChat((s) => s.meByServer[guild.server]?.id);
  const { isOwner, canManageChannels, canInvite, canSettings } = guildAbilities(guild, myId);
  const reviews = useGuildReviews(guild.key);
  const leaveOrDelete = useLeaveOrDelete(guild);
  const item = (label: ReactNode, onClick: () => void, className?: string) => (
    <button
      type="button"
      role="menuitem"
      className={className}
      onClick={() => {
        close();
        onClick();
      }}
    >
      {label}
    </button>
  );
  return (
    <>
      {reviews > 0 &&
        item(
          <>
            {t("reviews.guildReports")} <ReviewBadge count={reviews} />
          </>,
          () => open({ kind: "settings", tab: "reports" }),
        )}
      {canInvite && item(t("sidebar.invite"), () => open({ kind: "invite" }))}
      {canManageChannels &&
        item(t("sidebar.createChannel"), () => open({ kind: "channel", channelKind: "text", categoryId: null }))}
      {canManageChannels && item(t("sidebar.createCategory"), () => open({ kind: "category" }))}
      {canSettings && item(t("sidebar.settings"), () => open({ kind: "settings" }))}
      {item(t("notifications.settings"), () => open({ kind: "notifications" }))}
      <hr />
      {item(isOwner ? t("sidebar.deleteGuild") : t("sidebar.leaveGuild"), () => void leaveOrDelete(), "danger")}
    </>
  );
}

/** The dialog for `modal`, if any. */
export function GuildModals({
  guild,
  modal,
  onClose,
}: {
  guild: GuildEntry;
  modal: GuildModal | null;
  onClose: () => void;
}) {
  switch (modal?.kind) {
    case "channel":
      return (
        <CreateChannelModal
          guildId={guild.key}
          kind={modal.channelKind}
          categoryId={modal.categoryId}
          onClose={onClose}
        />
      );
    case "category":
      return <CreateCategoryModal guild={guild} onClose={onClose} />;
    case "invite":
      return <InviteModal guild={guild} onClose={onClose} />;
    case "notifications":
      return <NotificationSettingsModal targetKey={guild.key} onClose={onClose} />;
    case "settings":
      return <GuildSettings guildId={guild.key} initialTab={modal.tab} onClose={onClose} />;
    default:
      return null;
  }
}

/** Dialog state for one guild's menu. */
export function useGuildModal() {
  return useState<GuildModal | null>(null);
}
