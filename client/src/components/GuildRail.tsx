import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useShallow } from "zustand/react/shallow";

import { guildPrefs, unreadView, useChat, type GuildEntry, type Key } from "../store/chat";
import { GuildIcon } from "./GuildIcon";
import { GuildMenuItems, GuildModals, type GuildModal } from "./GuildMenu";
import { ContextMenu, contextMenuPoint } from "./Menu";
import { CreateGuildModal, JoinGuildModal } from "./modals/GuildModals";
import { Icon } from "./icons";

/** The right-click menu of a guild and the dialog chosen from it. */
function GuildContextMenu({ guild, at, onDone }: { guild: GuildEntry; at: { x: number; y: number }; onDone: () => void }) {
  const { t } = useTranslation();
  const [menuOpen, setMenuOpen] = useState(true);
  const [modal, setModal] = useState<GuildModal | null>(null);
  return (
    <>
      {menuOpen && (
        <ContextMenu x={at.x} y={at.y} label={t("rail.guildMenu", { name: guild.name })} onClose={onDone}>
          <GuildMenuItems guild={guild} close={() => setMenuOpen(false)} open={setModal} />
        </ContextMenu>
      )}
      <GuildModals guild={guild} modal={modal} onClose={onDone} />
      {!menuOpen && !modal && <DoneWhenIdle onDone={onDone} />}
    </>
  );
}

/** Unmounts the menu host once the chosen action needs no dialog. */
function DoneWhenIdle({ onDone }: { onDone: () => void }) {
  useEffect(() => onDone(), [onDone]);
  return null;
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

function GuildButton({ guildKey, active, onSelect }: { guildKey: Key; active: boolean; onSelect: () => void }) {
  const { t } = useTranslation();
  const g = useChat((s) => s.guilds[guildKey]);
  const homeServer = useChat((s) => s.homeServer);
  const { unread, mentions } = useGuildUnread(guildKey);
  const [menuAt, setMenuAt] = useState<{ x: number; y: number } | null>(null);
  if (!g) return null;
  const remote = g.server !== homeServer;
  const name = remote ? t("rail.remoteGuild", { name: g.name, server: g.server }) : g.name;
  const label = unread ? `${name} (${t("unread.unread")})` : name;
  // The menu lives outside the button so its clicks don't select the guild.
  return (
    <>
      <button
        type="button"
        className={`rail-item ${active ? "active" : ""} ${unread ? "unread" : ""}`}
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
        <MentionBadge count={mentions} />
      </button>
      {menuAt && <GuildContextMenu guild={g} at={menuAt} onDone={() => setMenuAt(null)} />}
    </>
  );
}

export function GuildRail() {
  const { t } = useTranslation();
  const order = useChat((s) => s.guildOrder);
  const dmMentions = useChat((s) =>
    Object.keys(s.dms).reduce((sum, k) => sum + unreadView(s, k).mentions, 0),
  );
  const selected = useChat((s) => s.selection.guildId);
  const select = useChat((s) => s.select);
  const [modal, setModal] = useState<"create" | "join" | null>(null);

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
      {order.map((key) => (
        <GuildButton key={key} guildKey={key} active={selected === key} onSelect={() => select(key)} />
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
