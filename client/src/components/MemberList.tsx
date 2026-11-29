import { useState } from "react";
import { useTranslation } from "react-i18next";

import { hasPermission, Permission, type User } from "../api/types";
import { useChat } from "../store/chat";
import { useGuildMembers, useMyIdAt } from "../store/hooks";
import { Avatar } from "./common";
import { ModerateMemberModal } from "./moderation/ModerateMemberModal";

export function MemberList({ guildId }: { guildId: string }) {
  const { t } = useTranslation();
  const members = useGuildMembers(guildId);
  const guild = useChat((s) => s.guilds[guildId]);
  // My id differs per server, so compare against my id at this guild's server.
  const myId = useMyIdAt(guildId);
  const [target, setTarget] = useState<User | null>(null);

  if (!guild) return null;
  const canKick = hasPermission(guild.my_permissions, Permission.KICK_MEMBERS);
  const canBan = hasPermission(guild.my_permissions, Permission.BAN_MEMBERS);
  // The server enforces the role hierarchy; here we only hide hopeless cases.
  const moderatable = (user: User) => (canKick || canBan) && user.id !== myId && user.id !== guild.owner_id;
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
              {moderatable(m.user) && (
                <button
                  type="button"
                  className="icon-button member-action"
                  onClick={() => setTarget(m.user)}
                  aria-label={t("moderation.title", { name: m.user.display_name })}
                  title={t("moderation.title", { name: m.user.display_name })}
                >
                  ⋯
                </button>
              )}
            </li>
          );
        })}
      </ul>
      {target && (
        <ModerateMemberModal guild={guild} user={target} canKick={canKick} canBan={canBan} onClose={() => setTarget(null)} />
      )}
    </aside>
  );
}
