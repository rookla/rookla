import { useEffect } from "react";
import { useTranslation } from "react-i18next";

import { useChat } from "../store/chat";
import { useApi } from "../store/session";
import { Avatar } from "./common";

export function MemberList({ guildId }: { guildId: string }) {
  const { t } = useTranslation();
  const api = useApi();
  const members = useChat((s) => s.members[guildId]);
  const guild = useChat((s) => s.guilds[guildId]);

  useEffect(() => {
    if (useChat.getState().members[guildId]) return;
    let cancelled = false;
    api
      .members(guildId)
      .then((list) => !cancelled && useChat.getState().setMembers(guildId, list))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [api, guildId]);

  if (!guild) return null;
  const sorted = (members ?? []).slice().sort((a, b) => a.user.display_name.localeCompare(b.user.display_name));
  const roleName = (id: string) => guild.roles.find((r) => r.id === id)?.name;

  return (
    <aside className="member-list" aria-label={t("members.title", { count: sorted.length })}>
      <h3 className="section-title">{t("members.title", { count: sorted.length })}</h3>
      <ul>
        {sorted.map((m) => {
          const roles = m.roles.map(roleName).filter(Boolean).join(", ");
          return (
            <li key={m.user.id} title={m.user.handle}>
              <Avatar name={m.user.display_name} size={28} />
              <div>
                <div className="user-name">
                  {m.user.display_name}
                  {m.user.id === guild.owner_id && <span className="badge">{t("members.owner")}</span>}
                </div>
                {roles && <div className="muted small">{roles}</div>}
              </div>
            </li>
          );
        })}
      </ul>
    </aside>
  );
}
