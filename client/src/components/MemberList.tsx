import { useState } from "react";
import { useTranslation } from "react-i18next";

import { hasPermission, Permission, type User } from "../api/types";
import { useChat } from "../store/chat";
import { memberColor } from "../roles";
import { useGuildMembers, useMyIdAt } from "../store/hooks";
import { Avatar } from "./common";
import { ModerateMemberModal } from "./moderation/ModerateMemberModal";
import { UserCard } from "./UserCard";

export function MemberList({ guildId }: { guildId: string }) {
  const { t } = useTranslation();
  const members = useGuildMembers(guildId);
  const guild = useChat((s) => s.guilds[guildId]);
  // My id differs per server, so compare against my id at this guild's server.
  const myId = useMyIdAt(guildId);
  const [target, setTarget] = useState<User | null>(null);
  const [card, setCard] = useState<User | null>(null);
  const blocked = useChat((s) => s.privacy?.blocked);

  if (!guild) return null;
  const canKick = hasPermission(guild.my_permissions, Permission.KICK_MEMBERS);
  const canBan = hasPermission(guild.my_permissions, Permission.BAN_MEMBERS);
  // The server enforces the role hierarchy; here we only hide hopeless cases.
  const moderatable = (user: User) => (canKick || canBan) && user.id !== myId && user.id !== guild.owner_id;
  const sorted = (members ?? []).slice().sort((a, b) => a.user.display_name.localeCompare(b.user.display_name));
  const roleName = (id: string) => guild.roles.find((r) => r.id === id)?.name;
  // Members whose account lives on another server than this guild.
  const remoteServer = (handle: string) => {
    const server = handle.slice(handle.indexOf(":") + 1);
    return server && server !== guild.server ? server : null;
  };

  return (
    <aside className="member-list" aria-label={t("members.title", { count: sorted.length })}>
      <h3 className="section-title">{t("members.title", { count: sorted.length })}</h3>
      <ul>
        {sorted.map((m) => {
          const roles = m.roles.map(roleName).filter(Boolean).join(", ");
          const remote = remoteServer(m.user.handle);
          return (
            <li key={m.user.id} title={m.user.handle}>
              <button type="button" className="member-open" onClick={() => setCard(m.user)}>
                <Avatar name={m.user.display_name} user={m.user} size={28} />
                <div>
                  <div className="user-name">
                    <span style={{ color: memberColor(m.roles, guild.roles) }}>{m.user.display_name}</span>
                    {m.user.id === guild.owner_id && <span className="badge">{t("members.owner")}</span>}
                    {blocked?.includes(m.user.handle) && <span className="badge">{t("privacy.blocked")}</span>}
                  </div>
                  {remote && <div className="muted small member-server">{t("members.fromServer", { server: remote })}</div>}
                  {roles && <div className="muted small">{roles}</div>}
                </div>
              </button>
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
      {card && (
        <UserCard
          user={card}
          onClose={() => setCard(null)}
          onModerate={
            moderatable(card)
              ? () => {
                  setTarget(card);
                  setCard(null);
                }
              : undefined
          }
        />
      )}
      {target && (
        <ModerateMemberModal guild={guild} user={target} canKick={canKick} canBan={canBan} onClose={() => setTarget(null)} />
      )}
    </aside>
  );
}
