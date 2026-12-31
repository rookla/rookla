import { useState, type DragEvent, type MouseEvent, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

import { hasPermission, Permission, type Channel, type ChannelCategory, type User } from "../api/types";
import {
  channelPrefs,
  isUnread,
  keyOf,
  serverOf,
  unreadView,
  useChat,
  type ChannelEntry,
  type GuildEntry,
  type Key,
  selectedServer,
} from "../store/chat";
import { categoryMove, sidebarGroups, sortCategories, type ChannelDrop } from "../store/layout";
import { GuildMenuItems, GuildModals, guildAbilities, type GuildModal } from "./GuildMenu";
import { ApiServer, useApiFor, useSession, type RemoteFailure } from "../store/session";
import { Avatar, errorText } from "./common";
import { Nameplate } from "./Decor";
import { alertDialog, confirmDialog } from "./dialogs";
import { CreateCategoryModal, NewDmModal } from "./modals/GuildModals";
import { moveChannel } from "./moveChannel";
import { CategoryPermissions } from "./settings/CategoryPermissions";
import { ChannelSettings } from "./settings/ChannelSettings";
import { AccountModal, type AccountTab } from "./account/AccountModal";
import { AdminModal } from "./admin/AdminModal";
import { useAccount } from "../store/hooks";
import { useJoinVoice, VoiceChannelItem, VoicePanel } from "./voice/Voice";
import { MentionBadge } from "./GuildRail";
import { ReviewBadge } from "./ReviewBadge";
import { useDecorationReviews, useGuildReviews, useOperatorReviews } from "../store/reviews";
import { MyAvatar, PresenceAvatar, StatusDot } from "./Presence";
import { effectiveStatus, MY_STATUSES, usePresence } from "../store/presence";
import { ContextMenuHost, contextMenuPoint, MenuItem, useContextMenu, useMenu, useMenuHost, type Point } from "./Menu";
import { Icon } from "./icons";
import { ackChannel } from "../store/notifications";
import { NotificationSettingsModal, setMuted } from "./NotificationSettings";
import { UserMenuItems } from "./UserMenu";
import { closeDm } from "../store/privacy";
import { closeUnreachableDm, useClosedRemoteDms, useUnreachableMatters } from "../store/remoteDms";
import { useVoice } from "../store/voice";

/** Mark as read, mute and notification settings of a text channel or DM. */
function ConversationItems({ channelKey }: { channelKey: Key }) {
  const { t } = useTranslation();
  const host = useMenuHost();
  const unread = useChat((s) => isUnread(s.readStates[channelKey]) || unreadView(s, channelKey).mentions > 0);
  const muted = useChat((s) => !!s.notificationSettings[channelKey]?.muted);
  const fail = (err: unknown) => void alertDialog(t("common.error"), errorText(t, err));
  return (
    <>
      <MenuItem disabled={!unread} onSelect={() => ackChannel(channelKey)}>
        {t("contextMenu.markRead")}
      </MenuItem>
      <MenuItem onSelect={() => void setMuted(channelKey, !muted).catch(fail)}>
        {muted ? t("contextMenu.unmute") : t("notifications.mute")}
      </MenuItem>
      <MenuItem
        onSelect={() => host?.openDialog((done) => <NotificationSettingsModal targetKey={channelKey} onClose={done} />)}
      >
        {t("notifications.settings")}
      </MenuItem>
    </>
  );
}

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

/** A DM in the list; right click opens the person's and the conversation's menu. */
function DmRow({ dm, title, peer, children }: { dm: ChannelEntry; title: string; peer?: User; children: ReactNode }) {
  const { t } = useTranslation();
  const menu = useContextMenu();
  const close = () => void closeDm(dm).catch((err) => alertDialog(t("common.error"), errorText(t, err)));
  const items = (
    <>
      <ConversationItems channelKey={dm.key} />
      <MenuItem onSelect={close}>{t("contextMenu.closeDm")}</MenuItem>
    </>
  );
  return (
    <li className="channel-item has-nameplate" onContextMenu={menu.onContextMenu}>
      <Nameplate user={peer} />
      {children}
      <button
        type="button"
        className="icon-button channel-gear"
        onClick={close}
        aria-label={t("sidebar.closeDm", { name: title })}
        title={t("sidebar.closeDm", { name: title })}
      >
        <Icon name="close" size={14} />
      </button>
      {menu.at && (
        <ContextMenuHost at={menu.at} label={t("contextMenu.channel", { name: title })} onDone={menu.close}>
          {peer ? (
            <UserMenuItems user={peer}>
              <hr />
              {items}
            </UserMenuItems>
          ) : (
            items
          )}
        </ContextMenuHost>
      )}
    </li>
  );
}

/** The other participant(s) of a DM, as seen by `me` (compared by handle,
 * because user ids differ between servers). */
export function dmTitle(channel: Channel, me: User | null): string {
  const others = (channel.recipients ?? []).filter((u) => u.handle !== me?.handle);
  return others.map((u) => u.display_name).join(", ") || "—";
}

/** Categories the user folded, per device (`server|id` keys). */
const COLLAPSED_KEY = "rookla.collapsedCategories";

function useCollapsed(): [Set<string>, (key: string) => void] {
  const [collapsed, setCollapsed] = useState<Set<string>>(() => {
    try {
      return new Set(JSON.parse(localStorage.getItem(COLLAPSED_KEY) ?? "[]") as string[]);
    } catch {
      return new Set();
    }
  });
  const toggle = (key: string) =>
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (!next.delete(key)) next.add(key);
      localStorage.setItem(COLLAPSED_KEY, JSON.stringify([...next]));
      return next;
    });
  return [collapsed, toggle];
}

/** `voice` is set for channels: they only reorder among their own kind. */
type Dragging = { type: "channel" | "category"; id: string; voice?: boolean } | null;
/** Drop marker: before or after a channel/category, or into a group header. */
type DropMark = { target: string; place: "before" | "after" | "into" } | null;

const lowerHalf = (e: DragEvent) => {
  const r = e.currentTarget.getBoundingClientRect();
  return e.clientY > r.top + r.height / 2;
};

function GuildChannels({ guild }: { guild: GuildEntry }) {
  const { t } = useTranslation();
  const reviews = useGuildReviews(guild.key);
  const api = useApiFor(guild.server);
  const myId = useChat((s) => s.meByServer[guild.server]?.id);
  const homeServer = useChat((s) => s.homeServer);
  const selected = useChat((s) => s.selection.channelId);
  const select = useChat((s) => s.select);
  const [modal, setModal] = useState<GuildModal | null>(null);
  const [channelSettings, setChannelSettings] = useState<string | null>(null);
  const [renaming, setRenaming] = useState<ChannelCategory | null>(null);
  const [categoryPermissions, setCategoryPermissions] = useState<string | null>(null);
  const [categoryMenu, setCategoryMenu] = useState<(Point & { category: ChannelCategory | null }) | null>(null);
  const [channelMenu, setChannelMenu] = useState<(Point & { channel: ChannelEntry }) | null>(null);
  const voiceChannel = useVoice((s) => s.channelKey);
  const join = useJoinVoice(guild);
  const [collapsed, toggleCollapsed] = useCollapsed();
  const [dragging, setDragging] = useState<Dragging>(null);
  const [mark, setMark] = useState<DropMark>(null);
  const menu = useMenu();
  const { canManageChannels } = guildAbilities(guild, myId);
  const canManageRoles = hasPermission(guild.my_permissions, Permission.MANAGE_ROLES);
  const canEditChannel = (c: Channel) =>
    hasPermission(c.my_permissions ?? guild.my_permissions, Permission.MANAGE_CHANNELS) || canManageRoles;
  const canMoveChannel = (c: Channel) =>
    hasPermission(c.my_permissions ?? guild.my_permissions, Permission.MANAGE_CHANNELS);
  const groups = sidebarGroups(guild);
  const categories = guild.categories;

  const gear = (c: ChannelEntry) =>
    canEditChannel(c) && (
      <button
        type="button"
        className="icon-button channel-gear"
        onClick={() => setChannelSettings(c.key)}
        aria-label={t("settings.channel.open", { name: c.name })}
        title={t("settings.channel.open", { name: c.name })}
      >
        <Icon name="settings" size={14} />
      </button>
    );

  async function attempt(fn: () => Promise<void>) {
    try {
      await fn();
    } catch (err) {
      await alertDialog(t("common.error"), errorText(t, err));
    }
  }

  const dropChannel = (channelId: string, drop: ChannelDrop) =>
    attempt(() => moveChannel(t, api, guild, channelId, drop));

  const moveCategory = (categoryId: string, beforeId: string | null) =>
    attempt(async () => {
      const ids = categoryMove(categories, categoryId, beforeId);
      const updated = await api.reorderCategories(guild.id, ids);
      useChat.getState().apply({ t: "CATEGORIES_UPDATE", d: { guild_id: guild.id, categories: updated } }, guild.server);
    });

  async function deleteCategory(category: ChannelCategory) {
    const ok = await confirmDialog({
      title: t("sidebar.category.delete"),
      message: t("sidebar.category.confirmDelete", { name: category.name }),
      confirmLabel: t("common.delete"),
      danger: true,
    });
    if (ok) await attempt(() => api.deleteCategory(guild.id, category.id));
  }

  /** The id of the next entry after `id`, skipping the dragged one. */
  const nextId = (ids: string[], id: string, skip: string) => ids.slice(ids.indexOf(id) + 1).find((x) => x !== skip) ?? null;

  function endDrag() {
    setDragging(null);
    setMark(null);
  }

  /** Drag handlers of a channel row. */
  const channelDnd = (c: ChannelEntry, categoryId: string | null, siblings: ChannelEntry[]) => {
    const movable = canManageChannels && canMoveChannel(c);
    const markClass =
      mark?.target === c.id ? (mark.place === "after" ? " drop-after" : " drop-before") : "";
    return {
      className: `${dragging?.id === c.id ? "dragging" : ""}${markClass}`,
      draggable: movable,
      onDragStart: (e: DragEvent<HTMLLIElement>) => {
        e.stopPropagation();
        e.dataTransfer.effectAllowed = "move";
        e.dataTransfer.setData("text/plain", c.name ?? "");
        setDragging({ type: "channel", id: c.id, voice: c.kind === "voice" });
      },
      onDragEnd: endDrag,
      onDragOver: (e: DragEvent<HTMLLIElement>) => {
        if (dragging?.type !== "channel" || dragging.id === c.id || dragging.voice !== (c.kind === "voice")) return;
        e.preventDefault();
        e.stopPropagation();
        const place = lowerHalf(e) ? "after" : "before";
        if (mark?.target !== c.id || mark.place !== place) setMark({ target: c.id, place });
      },
      onDrop: (e: DragEvent<HTMLLIElement>) => {
        if (dragging?.type !== "channel" || dragging.id === c.id || dragging.voice !== (c.kind === "voice")) return;
        e.preventDefault();
        e.stopPropagation();
        const ids = siblings.map((x) => x.id);
        const beforeId = lowerHalf(e) ? nextId(ids, c.id, dragging.id) : c.id;
        void dropChannel(dragging.id, { categoryId, beforeId });
        endDrag();
      },
    };
  };

  /** Drag handlers of a group header: channels drop into it, categories reorder. */
  const headerDnd = (category: ChannelCategory | null) => {
    const target = category ? `cat:${category.id}` : "cat:none";
    const markClass =
      mark?.target === target ? (mark.place === "into" ? " drop-into" : mark.place === "after" ? " drop-after" : " drop-before") : "";
    return {
      className: `${category && dragging?.id === category.id ? "dragging" : ""}${markClass}`,
      draggable: canManageChannels && !!category,
      onDragStart: (e: DragEvent<HTMLDivElement>) => {
        if (!category) return;
        e.dataTransfer.effectAllowed = "move";
        e.dataTransfer.setData("text/plain", category.name);
        setDragging({ type: "category", id: category.id });
      },
      onDragEnd: endDrag,
      onDragOver: (e: DragEvent<HTMLDivElement>) => {
        if (!dragging) return;
        let place: "before" | "after" | "into";
        if (dragging.type === "channel") place = "into";
        else if (category && dragging.id !== category.id) place = lowerHalf(e) ? "after" : "before";
        else return;
        e.preventDefault();
        if (mark?.target !== target || mark.place !== place) setMark({ target, place });
      },
      onDrop: (e: DragEvent<HTMLDivElement>) => {
        if (!dragging) return;
        e.preventDefault();
        if (dragging.type === "channel") {
          void dropChannel(dragging.id, { categoryId: category?.id ?? null, beforeId: null });
        } else if (category && dragging.id !== category.id) {
          const ids = sortCategories(categories).map((x) => x.id);
          const beforeId = lowerHalf(e) ? nextId(ids, category.id, dragging.id) : category.id;
          void moveCategory(dragging.id, beforeId);
        }
        endDrag();
      },
    };
  };

  async function deleteChannel(channel: ChannelEntry) {
    const ok = await confirmDialog({
      title: t("settings.channel.delete"),
      message: t("settings.channel.confirmDelete", { name: channel.name }),
      confirmLabel: t("common.delete"),
      danger: true,
    });
    if (!ok) return;
    await attempt(async () => {
      await api.deleteChannel(channel.id);
      useChat.getState().apply({ t: "CHANNEL_DELETE", d: { id: channel.id, guild_id: guild.id } }, guild.server);
    });
  }

  /** `null` is the group of channels without a category. */
  function categoryMenuItems(category: ChannelCategory | null) {
    const ids = sortCategories(categories).map((x) => x.id);
    const index = category ? ids.indexOf(category.id) : -1;
    const groupKey = category ? keyOf(guild.server, category.id) : null;
    return (
      <>
        {groupKey && (
          <MenuItem onSelect={() => toggleCollapsed(groupKey)}>
            {collapsed.has(groupKey) ? t("contextMenu.expand") : t("contextMenu.collapse")}
          </MenuItem>
        )}
        {canManageChannels && (
          <>
            {groupKey && <hr />}
            <MenuItem onSelect={() => setModal({ kind: "channel", channelKind: "text", categoryId: category?.id ?? null })}>
              {t("sidebar.createChannel")}
            </MenuItem>
            {!category && <MenuItem onSelect={() => setModal({ kind: "category" })}>{t("sidebar.createCategory")}</MenuItem>}
          </>
        )}
        {canManageRoles && category && (
          <MenuItem onSelect={() => setCategoryPermissions(category.id)}>{t("sidebar.category.permissions")}</MenuItem>
        )}
        {canManageChannels && category && (
          <>
            <MenuItem onSelect={() => setRenaming(category)}>{t("sidebar.category.rename")}</MenuItem>
            <MenuItem disabled={index <= 0} onSelect={() => void moveCategory(category.id, ids[index - 1] ?? null)}>
              {t("sidebar.category.moveUp")}
            </MenuItem>
            <MenuItem
              disabled={index >= ids.length - 1}
              onSelect={() => void moveCategory(category.id, ids[index + 2] ?? null)}
            >
              {t("sidebar.category.moveDown")}
            </MenuItem>
            <hr />
            <MenuItem danger onSelect={() => void deleteCategory(category)}>
              {t("sidebar.category.delete")}
            </MenuItem>
          </>
        )}
      </>
    );
  }

  function channelMenuItems(c: ChannelEntry) {
    const voice = c.kind === "voice";
    const here = voiceChannel === c.key;
    const editable = canEditChannel(c);
    const deletable = canMoveChannel(c);
    return (
      <>
        {!voice && <ConversationItems channelKey={c.key} />}
        {voice && !here && (
          <MenuItem disabled={!canConnectTo(c)} onSelect={() => void join(c)}>
            {t("voice.join")}
          </MenuItem>
        )}
        {voice && here && (
          <MenuItem onSelect={() => void useVoice.getState().leave()}>{t("voice.leave")}</MenuItem>
        )}
        {(editable || deletable) && <hr />}
        {editable && <MenuItem onSelect={() => setChannelSettings(c.key)}>{t("contextMenu.editChannel")}</MenuItem>}
        {deletable && (
          <MenuItem danger onSelect={() => void deleteChannel(c)}>
            {t("settings.channel.delete")}
          </MenuItem>
        )}
      </>
    );
  }

  const canConnectTo = (c: Channel) => hasPermission(c.my_permissions ?? guild.my_permissions, Permission.CONNECT);

  /** Right click on a channel row (not on portals rendered inside it). */
  const onChannelMenu = (c: ChannelEntry) => (e: MouseEvent<HTMLElement>) => {
    if (!e.currentTarget.contains(e.target as Node)) return;
    e.preventDefault();
    setChannelMenu({ channel: c, ...contextMenuPoint(e) });
  };

  return (
    <>
      <header className="sidebar-header">
        <button type="button" className="guild-name" {...menu.triggerProps}>
          <span className="guild-title">
            <span>{guild.name}</span>
            {guild.server !== homeServer && <span className="muted small">{guild.server}</span>}
          </span>
          <ReviewBadge count={reviews} />
          <Icon name="chevronDown" size={16} />
        </button>
        {menu.open && (
          <div className="menu" {...menu.menuProps}>
            <GuildMenuItems guild={guild} close={() => menu.close(false)} open={setModal} />
          </div>
        )}
      </header>
      <div className="sidebar-section channel-section">
        {groups.map(({ category, channels }) => {
          // Members who can't add channels don't see empty categories.
          if (!channels.length && !canManageChannels && (category || categories.length)) return null;
          const groupKey = category ? keyOf(guild.server, category.id) : null;
          const folded = !!groupKey && collapsed.has(groupKey);
          const shown = folded ? channels.filter((c) => c.key === selected) : channels;
          const header = headerDnd(category);
          return (
            <section key={category?.id ?? "none"} className="channel-group" aria-label={category?.name ?? t("sidebar.channels")}>
              <div
                className={`section-title category-title ${header.className}`}
                draggable={header.draggable}
                onDragStart={header.onDragStart}
                onDragEnd={header.onDragEnd}
                onDragOver={header.onDragOver}
                onDrop={header.onDrop}
                onContextMenu={(e) => {
                  if (!category && !canManageChannels) return;
                  e.preventDefault();
                  setCategoryMenu({ category, ...contextMenuPoint(e) });
                }}
              >
                {category ? (
                  <button
                    type="button"
                    className="category-toggle"
                    aria-expanded={!folded}
                    onClick={() => groupKey && toggleCollapsed(groupKey)}
                  >
                    <Icon name={folded ? "chevronRight" : "chevronDown"} size={12} />
                    <span>{category.name}</span>
                  </button>
                ) : (
                  <span>{t("sidebar.channels")}</span>
                )}
                {(canManageChannels || (canManageRoles && category)) && (
                  <span className="category-actions">
                    {category && (
                      <button
                        type="button"
                        className="icon-button"
                        onClick={(e) => setCategoryMenu({ category, ...contextMenuPoint(e) })}
                        aria-label={t("sidebar.category.menu", { name: category.name })}
                        title={t("sidebar.category.menu", { name: category.name })}
                      >
                        <Icon name="more" size={16} />
                      </button>
                    )}
                    {canManageChannels && (
                      <button
                        type="button"
                        className="icon-button"
                        onClick={() =>
                          setModal({ kind: "channel", channelKind: "text", categoryId: category?.id ?? null })
                        }
                        aria-label={t("sidebar.createChannelIn", { name: category?.name ?? t("sidebar.channels") })}
                        title={t("sidebar.createChannelIn", { name: category?.name ?? t("sidebar.channels") })}
                      >
                        <Icon name="plus" size={16} />
                      </button>
                    )}
                  </span>
                )}
              </div>
              <ul className="channel-list">
                {shown.map((c, i) => {
                  const dnd = channelDnd(c, category?.id ?? null, channels);
                  if (c.kind === "voice") {
                    // Text channels come first; a gap separates the voice channels.
                    const first = i > 0 && shown[i - 1]?.kind !== "voice";
                    return (
                      <VoiceChannelItem
                        key={c.key}
                        guild={guild}
                        channel={c}
                        gear={gear(c)}
                        itemProps={{
                          ...dnd,
                          className: `${dnd.className}${first ? " kind-break" : ""}`,
                          onContextMenu: onChannelMenu(c),
                        }}
                      />
                    );
                  }
                  return (
                    <li key={c.key} {...dnd} className={`channel-item ${dnd.className}`} onContextMenu={onChannelMenu(c)}>
                      <TextChannelButton
                        channelKey={c.key}
                        name={c.name ?? ""}
                        active={c.key === selected}
                        onSelect={() => select(guild.key, c.key)}
                      />
                      {gear(c)}
                    </li>
                  );
                })}
              </ul>
            </section>
          );
        })}
      </div>
      {categoryMenu && (
        <ContextMenuHost
          key={`${categoryMenu.x},${categoryMenu.y}`}
          at={categoryMenu}
          label={t("sidebar.category.menu", { name: categoryMenu.category?.name ?? t("sidebar.channels") })}
          onDone={() => setCategoryMenu(null)}
        >
          {categoryMenuItems(categoryMenu.category)}
        </ContextMenuHost>
      )}
      {channelMenu && (
        <ContextMenuHost
          key={`${channelMenu.x},${channelMenu.y}`}
          at={channelMenu}
          label={t("contextMenu.channel", { name: channelMenu.channel.name })}
          onDone={() => setChannelMenu(null)}
        >
          {channelMenuItems(channelMenu.channel)}
        </ContextMenuHost>
      )}
      <GuildModals guild={guild} modal={modal} onClose={() => setModal(null)} />
      {renaming && <CreateCategoryModal guild={guild} category={renaming} onClose={() => setRenaming(null)} />}
      {categoryPermissions && (
        <CategoryPermissions
          guildKey={guild.key}
          categoryId={categoryPermissions}
          onClose={() => setCategoryPermissions(null)}
        />
      )}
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
  const statuses = useSession((s) => s.statuses);
  const failures = useSession((s) => s.remoteFailures);
  const retryRemote = useSession((s) => s.retryRemote);
  const closedRemote = useClosedRemoteDms();
  // DMs on other servers that haven't loaded yet (once connected, one that
  // isn't listed is closed).
  const pending = remoteDms.filter((d) => {
    const key = keyOf(d.server, d.channel_id);
    return !(key in dms) && !(key in closedRemote) && statuses[d.server] !== "connected";
  });

  async function openPending(server: string, channelId: string) {
    // Unreachable: the notice above the list says so, just try again.
    if (failures[server]) {
      retryRemote(server);
      return;
    }
    try {
      await connectRemote(server);
      select("@me", keyOf(server, channelId));
    } catch {
      retryRemote(server);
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
            const others = (c.recipients ?? []).filter((u) => u.handle !== me?.handle);
            return (
              <DmRow key={c.key} dm={c} title={title} peer={others.length === 1 ? others[0] : undefined}>
                <DmButton
                  channelKey={c.key}
                  title={title}
                  peer={others[0]}
                  active={c.key === selected}
                  onSelect={() => select("@me", c.key)}
                />
              </DmRow>
            );
          })}
          {pending.map((d) => (
            <li key={keyOf(d.server, d.channel_id)} className="channel-item">
              <button
                type="button"
                title={t("sidebar.remoteDm", { server: d.server })}
                onClick={() => void openPending(d.server, d.channel_id)}
              >
                <Avatar name={d.with_display_name} size={24} />
                {d.with_display_name}
                <span className="muted small">
                  {failures[d.server] ? t("sidebar.remoteDmOffline") : t("common.loading")}
                </span>
              </button>
              <button
                type="button"
                className="icon-button channel-gear"
                onClick={() => closeUnreachableDm(d.server, d.channel_id)}
                aria-label={t("sidebar.closeDm", { name: d.with_display_name })}
                title={t("sidebar.closeDm", { name: d.with_display_name })}
              >
                <Icon name="close" size={14} />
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
  const failures = useSession((s) => s.remoteFailures);
  const retry = useSession((s) => s.retryRemote);
  const entries = Object.entries(failures);
  if (!entries.length) return null;
  return (
    <ul className="remote-failures">
      {entries.map(([server, f]) => (
        <RemoteFailureItem key={server} server={server} failure={f} retry={retry} />
      ))}
    </ul>
  );
}

function RemoteFailureItem({
  server,
  failure,
  retry,
}: {
  server: string;
  failure: RemoteFailure;
  retry: (server: string) => void;
}) {
  const { t } = useTranslation();
  if (!useUnreachableMatters(server)) return null;
  return (
    <li className="connection status-closed" title={failure.message}>
      {failure.retryAt === null ? t("status.remoteGaveUp", { server }) : t("status.remoteRetrying", { server })}{" "}
      <button type="button" className="link-button" onClick={() => retry(server)}>
        {t("status.retryNow")}
      </button>
    </li>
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
  const [panel, setPanel] = useState<{ kind: "account"; tab: AccountTab } | { kind: "admin"; server: string } | null>(null);
  const server = useChat(selectedServer);
  const menu = useMenu();
  const shown = effectiveStatus(pref, away);
  const decorationReviews = useDecorationReviews();
  const escalated = useOperatorReviews(server);
  const operatorReviews = account?.is_admin ? escalated : 0;
  const reviews = decorationReviews + operatorReviews;

  const open = (next: NonNullable<typeof panel>) => {
    menu.close(false);
    setPanel(next);
  };

  return (
    <footer className="user-panel">
      <RemoteFailures />
      {status !== "connected" && <div className={`connection status-${status}`}>{t(`status.${status}`)}</div>}
      {me && (
        <div className="user-bar has-nameplate">
          <Nameplate user={me} />
          <button
            type="button"
            className="user-info"
            {...menu.triggerProps}
            aria-label={[
              t("userMenu.open", { name: me.display_name, status: t(`presence.${shown === "invisible" ? "offline" : shown}`) }),
              ...(reviews > 0 ? [t("reviews.open", { count: reviews })] : []),
            ].join(", ")}
          >
            <MyAvatar user={me} size={32} />
            <span className="user-text">
              <span className="user-name">{me.display_name}</span>
              <span className="user-handle" title={me.handle}>
                {me.handle}
              </span>
            </span>
            <ReviewBadge count={reviews} />
          </button>
          <button
            type="button"
            className="icon-button"
            onClick={() => open({ kind: "account", tab: "profile" })}
            aria-label={t("userMenu.settings")}
            title={t("userMenu.settings")}
          >
            <Icon name="settings" size={16} />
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
          <button type="button" role="menuitem" onClick={() => open({ kind: "account", tab: "decorations" })}>
            {t("userMenu.decorations")} <ReviewBadge count={decorationReviews} />
          </button>
          <button type="button" role="menuitem" onClick={() => open({ kind: "account", tab: "appearance" })}>
            {t("userMenu.appearance")}
          </button>
          <button type="button" role="menuitem" onClick={() => open({ kind: "account", tab: "privacy" })}>
            {t("userMenu.settings")}
          </button>
          {account?.is_admin && server && (
            <button type="button" role="menuitem" onClick={() => open({ kind: "admin", server })}>
              {t("admin.open")} <ReviewBadge count={operatorReviews} />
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
      {panel?.kind === "admin" && (
        <ApiServer.Provider value={panel.server}>
          <AdminModal onClose={() => setPanel(null)} />
        </ApiServer.Provider>
      )}
    </footer>
  );
}

export function Sidebar() {
  const guildId = useChat((s) => s.selection.guildId);
  const guild = useChat((s) => (guildId === "@me" ? undefined : s.guilds[guildId]));

  return (
    <aside className="sidebar">
      {/* Keyed: a dialog opened there must not move on to the next guild. */}
      {guild ? <GuildChannels key={guild.key} guild={guild} /> : <DirectMessages />}
      <VoicePanel />
      <UserPanel />
    </aside>
  );
}
