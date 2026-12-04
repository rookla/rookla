import { useState, type DragEvent } from "react";
import { useTranslation } from "react-i18next";

import { hasPermission, Permission, type Channel, type ChannelCategory, type User } from "../api/types";
import {
  channelPrefs,
  keyOf,
  serverOf,
  unreadView,
  useChat,
  type ChannelEntry,
  type GuildEntry,
  type Key,
} from "../store/chat";
import { categoryMove, channelMove, sidebarGroups, sortCategories, type ChannelDrop } from "../store/layout";
import { GuildMenuItems, GuildModals, guildAbilities, type GuildModal } from "./GuildMenu";
import { useApiFor, useSession } from "../store/session";
import { Avatar, errorText } from "./common";
import { alertDialog, confirmDialog } from "./dialogs";
import { CreateCategoryModal, NewDmModal } from "./modals/GuildModals";
import { ChannelSettings } from "./settings/ChannelSettings";
import { AccountModal, type AccountTab } from "./account/AccountModal";
import { AdminModal } from "./admin/AdminModal";
import { useAccount } from "../store/hooks";
import { VoiceChannelItem, VoicePanel } from "./voice/Voice";
import { MentionBadge } from "./GuildRail";
import { MyAvatar, PresenceAvatar, StatusDot } from "./Presence";
import { effectiveStatus, MY_STATUSES, usePresence } from "../store/presence";
import { ContextMenu, contextMenuPoint, useMenu } from "./Menu";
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
  const api = useApiFor(guild.server);
  const myId = useChat((s) => s.meByServer[guild.server]?.id);
  const homeServer = useChat((s) => s.homeServer);
  const selected = useChat((s) => s.selection.channelId);
  const select = useChat((s) => s.select);
  const [modal, setModal] = useState<GuildModal | null>(null);
  const [channelSettings, setChannelSettings] = useState<string | null>(null);
  const [renaming, setRenaming] = useState<ChannelCategory | null>(null);
  const [categoryMenu, setCategoryMenu] = useState<{ category: ChannelCategory; x: number; y: number } | null>(null);
  const [collapsed, toggleCollapsed] = useCollapsed();
  const [dragging, setDragging] = useState<Dragging>(null);
  const [mark, setMark] = useState<DropMark>(null);
  const menu = useMenu();
  const { canManageChannels } = guildAbilities(guild, myId);
  const canEditChannel = (c: Channel) =>
    hasPermission(c.my_permissions ?? guild.my_permissions, Permission.MANAGE_CHANNELS) ||
    hasPermission(guild.my_permissions, Permission.MANAGE_ROLES);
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

  const moveChannel = (channelId: string, drop: ChannelDrop) =>
    attempt(async () => {
      const placements = channelMove(guild, channelId, drop);
      if (!placements.length) return;
      for (const c of await api.placeChannels(guild.id, placements)) {
        useChat.getState().apply({ t: "CHANNEL_UPDATE", d: c }, guild.server);
      }
    });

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
        void moveChannel(dragging.id, { categoryId, beforeId });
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
          void moveChannel(dragging.id, { categoryId: category?.id ?? null, beforeId: null });
        } else if (category && dragging.id !== category.id) {
          const ids = sortCategories(categories).map((x) => x.id);
          const beforeId = lowerHalf(e) ? nextId(ids, category.id, dragging.id) : category.id;
          void moveCategory(dragging.id, beforeId);
        }
        endDrag();
      },
    };
  };

  function categoryMenuItems(category: ChannelCategory) {
    const ids = sortCategories(categories).map((x) => x.id);
    const index = ids.indexOf(category.id);
    const item = (label: string, onClick: () => void, opts: { danger?: boolean; disabled?: boolean } = {}) => (
      <button
        type="button"
        role="menuitem"
        className={opts.danger ? "danger" : undefined}
        disabled={opts.disabled}
        onClick={() => {
          setCategoryMenu(null);
          onClick();
        }}
      >
        {label}
      </button>
    );
    return (
      <>
        {item(t("sidebar.createChannel"), () =>
          setModal({ kind: "channel", channelKind: "text", categoryId: category.id }),
        )}
        {item(t("sidebar.category.rename"), () => setRenaming(category))}
        {item(t("sidebar.category.moveUp"), () => void moveCategory(category.id, ids[index - 1] ?? null), {
          disabled: index <= 0,
        })}
        {item(t("sidebar.category.moveDown"), () => void moveCategory(category.id, ids[index + 2] ?? null), {
          disabled: index >= ids.length - 1,
        })}
        <hr />
        {item(t("sidebar.category.delete"), () => void deleteCategory(category), { danger: true })}
      </>
    );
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
                  if (!category || !canManageChannels) return;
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
                {canManageChannels && (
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
                        itemProps={{ ...dnd, className: `${dnd.className}${first ? " kind-break" : ""}` }}
                      />
                    );
                  }
                  return (
                    <li key={c.key} {...dnd} className={`channel-item ${dnd.className}`}>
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
        <ContextMenu
          x={categoryMenu.x}
          y={categoryMenu.y}
          label={t("sidebar.category.menu", { name: categoryMenu.category.name })}
          onClose={() => setCategoryMenu(null)}
        >
          {categoryMenuItems(categoryMenu.category)}
        </ContextMenu>
      )}
      <GuildModals guild={guild} modal={modal} onClose={() => setModal(null)} />
      {renaming && <CreateCategoryModal guild={guild} category={renaming} onClose={() => setRenaming(null)} />}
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
