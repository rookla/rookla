import { useState } from "react";
import { useTranslation } from "react-i18next";

import { useChat } from "../store/chat";
import { initials } from "./common";
import { CreateGuildModal, JoinGuildModal } from "./modals/GuildModals";

export function GuildRail() {
  const { t } = useTranslation();
  const guilds = useChat((s) => s.guilds);
  const order = useChat((s) => s.guildOrder);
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
      {order.map((id) => {
        const g = guilds[id];
        if (!g) return null;
        return (
          <button
            key={id}
            type="button"
            className={`rail-item ${selected === id ? "active" : ""}`}
            title={g.name}
            aria-label={g.name}
            onClick={() => select(id)}
          >
            {initials(g.name)}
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
