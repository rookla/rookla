import { useState, type DragEvent } from "react";
import { useTranslation } from "react-i18next";
import { useShallow } from "zustand/react/shallow";

import { guildPrefs, unreadView, useChat, type GuildEntry, type Key } from "../store/chat";
import { arrangeGuilds, saveGuildMove } from "../store/guildOrder";
import { errorText } from "./common";
import { alertDialog } from "./dialogs";
import { GuildIcon } from "./GuildIcon";
import { ReviewBadge } from "./ReviewBadge";
import { useGuildReviews } from "../store/reviews";
import { GuildMenuItems, GuildModals } from "./GuildMenu";
import { ContextMenuHost, contextMenuPoint, MenuItem, useMenuHost, type Point } from "./Menu";
import { CreateGuildModal, JoinGuildModal } from "./modals/GuildModals";
import { Icon } from "./icons";

/** Moves a guild one place; undefined where that isn't possible. */
type Moves = { up?: () => void; down?: () => void };

/** The right-click menu of a guild and the dialog chosen from it. */
function GuildContextMenu({
  guild,
  moves,
  at,
  onDone,
}: {
  guild: GuildEntry;
  moves: Moves | null;
  at: Point;
  onDone: () => void;
}) {
  const { t } = useTranslation();
  return (
    <ContextMenuHost at={at} label={t("rail.guildMenu", { name: guild.name })} onDone={onDone}>
      <GuildItems guild={guild} moves={moves} />
    </ContextMenuHost>
  );
}

function GuildItems({ guild, moves }: { guild: GuildEntry; moves: Moves | null }) {
  const { t } = useTranslation();
  const host = useMenuHost();
  return (
    <>
      {/* The way to sort with a keyboard or on a phone, where dragging doesn't work. */}
      {moves && (
        <>
          <MenuItem disabled={!moves.up} onSelect={() => moves.up?.()}>
            {t("sidebar.category.moveUp")}
          </MenuItem>
          <MenuItem disabled={!moves.down} onSelect={() => moves.down?.()}>
            {t("sidebar.category.moveDown")}
          </MenuItem>
          <hr />
        </>
      )}
      <GuildMenuItems
        guild={guild}
        close={() => host?.close()}
        open={(modal) => host?.openDialog((done) => <GuildModals guild={guild} modal={modal} onClose={done} />)}
      />
    </>
  );
}

/** Unread state summed over channels. */
function summarize(views: { unread: boolean; mentions: number }[]): { unread: boolean; mentions: number } {
  return {
    unread: views.some((v) => v.unread),
    mentions: views.reduce((sum, v) => sum + v.mentions, 0),
  };
}

export function MentionBadge({ count }: { count: number }) {
  const { t } = useTranslation();
  if (count <= 0) return null;
  return (
    <span className="mention-badge" aria-label={t("unread.mentions", { count })}>
      {count > 99 ? "99+" : count}
    </span>
  );
}

function useGuildUnread(key: Key) {
  return useChat(
    useShallow((s) => {
      const sum = summarize(s.guilds[key]?.channels.map((c) => unreadView(s, c.key)) ?? []);
      // A muted guild shows no unread marker (mention counts stay).
      return guildPrefs(s, key).muted ? { ...sum, unread: false } : sum;
    }),
  );
}

/** Drag handlers and the drop marker of a rail button. */
type RailDnd = {
  className: string;
  draggable: boolean;
  onDragStart: (e: DragEvent<HTMLElement>) => void;
  onDragEnd: () => void;
  onDragOver: (e: DragEvent<HTMLElement>) => void;
  onDrop: (e: DragEvent<HTMLElement>) => void;
};

function GuildButton({
  guildKey,
  active,
  onSelect,
  moves,
  dnd: { className: dndClass, ...dnd },
}: {
  guildKey: Key;
  active: boolean;
  onSelect: () => void;
  moves: Moves | null;
  dnd: RailDnd;
}) {
  const { t } = useTranslation();
  const g = useChat((s) => s.guilds[guildKey]);
  const homeServer = useChat((s) => s.homeServer);
  const { unread, mentions } = useGuildUnread(guildKey);
  const reviews = useGuildReviews(guildKey);
  const [menuAt, setMenuAt] = useState<{ x: number; y: number } | null>(null);
  if (!g) return null;
  const remote = g.server !== homeServer;
  const name = remote ? t("rail.remoteGuild", { name: g.name, server: g.server }) : g.name;
  const notes = [unread && t("unread.unread"), reviews > 0 && t("reviews.open", { count: reviews })].filter(Boolean);
  const label = notes.length ? `${name} (${notes.join(", ")})` : name;
  // The menu lives outside the button so its clicks don't select the guild.
  return (
    <>
      <button
        type="button"
        {...dnd}
        className={`rail-item ${active ? "active" : ""} ${unread ? "unread" : ""} ${dndClass}`}
        title={name}
        aria-label={label}
        aria-current={active ? "page" : undefined}
        onClick={onSelect}
        onContextMenu={(e) => {
          e.preventDefault();
          setMenuAt(contextMenuPoint(e));
        }}
      >
        <GuildIcon guild={g} size={44} />
        {remote && (
          <span className="server-badge" aria-hidden="true">
            {g.server.charAt(0).toUpperCase()}
          </span>
        )}
        <ReviewBadge count={reviews} />
        <MentionBadge count={mentions} />
      </button>
      {menuAt && <GuildContextMenu guild={g} moves={moves} at={menuAt} onDone={() => setMenuAt(null)} />}
    </>
  );
}

export function GuildRail() {
  const { t } = useTranslation();
  const listed = useChat((s) => s.guildOrder);
  const saved = useChat((s) => s.savedOrder);
  const order = arrangeGuilds(listed, saved);
  const sortable = saved !== null && order.length > 1;
  const [dragging, setDragging] = useState<Key | null>(null);
  const [mark, setMark] = useState<{ target: Key; after: boolean } | null>(null);
  const dmMentions = useChat((s) =>
    Object.keys(s.dms).reduce((sum, k) => sum + unreadView(s, k).mentions, 0),
  );
  const selected = useChat((s) => s.selection.guildId);
  const select = useChat((s) => s.select);
  const [modal, setModal] = useState<"create" | "join" | null>(null);

  const move = (key: Key, before: Key | null) =>
    void saveGuildMove(order, key, before).catch((err: unknown) => alertDialog(t("common.error"), errorText(t, err)));

  const moves = (at: number): Moves | null => {
    const key = order[at]!;
    if (!sortable) return null;
    return {
      up: at > 0 ? () => move(key, order[at - 1]!) : undefined,
      down: at < order.length - 1 ? () => move(key, order[at + 2] ?? null) : undefined,
    };
  };

  function endDrag() {
    setDragging(null);
    setMark(null);
  }

  const lowerHalf = (e: DragEvent<HTMLElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    return e.clientY > r.top + r.height / 2;
  };

  const dnd = (key: Key): RailDnd => ({
    className: [
      dragging === key && "dragging",
      mark?.target === key && (mark.after ? "drop-after" : "drop-before"),
    ]
      .filter(Boolean)
      .join(" "),
    draggable: sortable,
    onDragStart: (e) => {
      e.dataTransfer.effectAllowed = "move";
      e.dataTransfer.setData("text/plain", useChat.getState().guilds[key]?.name ?? "");
      setDragging(key);
    },
    onDragEnd: endDrag,
    onDragOver: (e) => {
      if (!dragging || dragging === key) return;
      e.preventDefault();
      const after = lowerHalf(e);
      if (mark?.target !== key || mark.after !== after) setMark({ target: key, after });
    },
    onDrop: (e) => {
      if (!dragging || dragging === key) return;
      e.preventDefault();
      const rest = order.filter((k) => k !== dragging);
      move(dragging, lowerHalf(e) ? (rest[rest.indexOf(key) + 1] ?? null) : key);
      endDrag();
    },
  });

  return (
    <nav className="guild-rail" aria-label={t("rail.label")}>
      <button
        type="button"
        className={`rail-item ${selected === "@me" ? "active" : ""}`}
        title={t("rail.directMessages")}
        aria-label={t("rail.directMessages")}
        aria-current={selected === "@me" ? "page" : undefined}
        onClick={() => select("@me")}
      >
        <Icon name="dms" size={20} />
        <MentionBadge count={dmMentions} />
      </button>
      <hr />
      {order.map((key, at) => (
        <GuildButton
          key={key}
          guildKey={key}
          active={selected === key}
          onSelect={() => select(key)}
          moves={moves(at)}
          dnd={dnd(key)}
        />
      ))}
      <button
        type="button"
        className="rail-item add"
        title={t("rail.createGuild")}
        aria-label={t("rail.createGuild")}
        onClick={() => setModal("create")}
      >
        <Icon name="plus" size={20} />
      </button>
      <button
        type="button"
        className="rail-item add"
        title={t("rail.joinGuild")}
        aria-label={t("rail.joinGuild")}
        onClick={() => setModal("join")}
      >
        <Icon name="join" size={20} />
      </button>

      {modal === "create" && <CreateGuildModal onClose={() => setModal(null)} />}
      {modal === "join" && <JoinGuildModal onClose={() => setModal(null)} />}
    </nav>
  );
}
