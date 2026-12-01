import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useShallow } from "zustand/react/shallow";

import { isUnread, useChat, type ChannelRead, type Key } from "../store/chat";
import { initials } from "./common";
import { CreateGuildModal, JoinGuildModal } from "./modals/GuildModals";

/** Unread state summed over channels. */
function summarize(reads: (ChannelRead | undefined)[]): { unread: boolean; mentions: number } {
  let unread = false;
  let mentions = 0;
  for (const r of reads) {
    if (!isUnread(r)) continue;
    unread = true;
    mentions += r!.mentions;
  }
  return { unread, mentions };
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
    useShallow((s) => summarize(s.guilds[key]?.channels.map((c) => s.readStates[c.key]) ?? [])),
  );
}

function GuildButton({ guildKey, active, onSelect }: { guildKey: Key; active: boolean; onSelect: () => void }) {
  const { t } = useTranslation();
  const g = useChat((s) => s.guilds[guildKey]);
  const homeServer = useChat((s) => s.homeServer);
  const { unread, mentions } = useGuildUnread(guildKey);
  if (!g) return null;
  const remote = g.server !== homeServer;
  const name = remote ? t("rail.remoteGuild", { name: g.name, server: g.server }) : g.name;
  const label = unread ? `${name} (${t("unread.unread")})` : name;
  return (
    <button
      type="button"
      className={`rail-item ${active ? "active" : ""} ${unread ? "unread" : ""}`}
      title={name}
      aria-label={label}
      onClick={onSelect}
    >
      {initials(g.name)}
      {remote && (
        <span className="server-badge" aria-hidden="true">
          {g.server.charAt(0).toUpperCase()}
        </span>
      )}
      <MentionBadge count={mentions} />
    </button>
  );
}

export function GuildRail() {
  const { t } = useTranslation();
  const order = useChat((s) => s.guildOrder);
  const dmMentions = useChat((s) =>
    Object.keys(s.dms).reduce((sum, k) => sum + (isUnread(s.readStates[k]) ? s.readStates[k]!.mentions : 0), 0),
  );
  const selected = useChat((s) => s.selection.guildId);
  const select = useChat((s) => s.select);
  const [modal, setModal] = useState<"create" | "join" | null>(null);

  return (
    <nav className="guild-rail" aria-label={t("rail.directMessages")}>
      <button
        type="button"
        className={`rail-item ${selected === "@me" ? "active" : ""}`}
        title={t("rail.directMessages")}
        aria-label={t("rail.directMessages")}
        onClick={() => select("@me")}
      >
        ✉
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
        +
      </button>
      <button
        type="button"
        className="rail-item add"
        title={t("rail.joinGuild")}
        aria-label={t("rail.joinGuild")}
        onClick={() => setModal("join")}
      >
        ⇥
      </button>

      {modal === "create" && <CreateGuildModal onClose={() => setModal(null)} />}
      {modal === "join" && <JoinGuildModal onClose={() => setModal(null)} />}
    </nav>
  );
}
