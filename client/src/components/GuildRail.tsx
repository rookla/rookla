import { useState } from "react";
import { useTranslation } from "react-i18next";

import { useChat } from "../store/chat";
import { initials } from "./common";
import { CreateGuildModal, JoinGuildModal } from "./modals/GuildModals";

export function GuildRail() {
  const { t } = useTranslation();
  const guilds = useChat((s) => s.guilds);
  const order = useChat((s) => s.guildOrder);
  const homeServer = useChat((s) => s.homeServer);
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
      </button>
      <hr />
      {order.map((key) => {
        const g = guilds[key];
        if (!g) return null;
        const remote = g.server !== homeServer;
        const label = remote ? t("rail.remoteGuild", { name: g.name, server: g.server }) : g.name;
        return (
          <button
            key={key}
            type="button"
            className={`rail-item ${selected === key ? "active" : ""}`}
            title={label}
            aria-label={label}
            onClick={() => select(key)}
          >
            {initials(g.name)}
            {remote && (
              <span className="server-badge" aria-hidden="true">
                {g.server.charAt(0).toUpperCase()}
              </span>
            )}
          </button>
        );
      })}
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
