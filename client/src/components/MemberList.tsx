import { useMemo, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

import type { User } from "../api/types";
import { useChat, type Key } from "../store/chat";
import { memberColor } from "../roles";
import { useGuildMembers, useMyIdAt } from "../store/hooks";
import { useEnsureMembers } from "../store/members";
import { isOpen, useChannelViewers, viewerTest } from "../store/viewers";
import { MoreMembers } from "./MemberFilter";
import { usePresence } from "../store/presence";
import { keyOf } from "../store/chat";
import { Modal } from "./common";
import { Nameplate } from "./Decor";
import type { Anchor } from "./Popover";
import { PresenceAvatar } from "./Presence";
import { ModerateMemberModal } from "./moderation/ModerateMemberModal";
import { UserCard } from "./UserCard";
import { Icon } from "./icons";
import { useContextMenu } from "./Menu";
import { moderation, UserMenu } from "./UserMenu";

/** A member row; right click opens the person's menu. */
function MemberRow({ guildKey, user, className, children }: { guildKey: string; user: User; className: string; children: ReactNode }) {
  const menu = useContextMenu();
  return (
    <li title={user.handle} className={className} onContextMenu={menu.onContextMenu}>
      {children}
      {menu.at && <UserMenu user={user} guildKey={guildKey} at={menu.at} onDone={menu.close} />}
    </li>
  );
}

/** Large guilds: at most this many viewers of a private channel are looked up. */
const VIEWERS_LOADED = 500;

/**
 * The members who see the open channel: the column on the right or, with
 * `onClose`, an overlay for compact layouts.
 */
export function MemberList({
  guildId,
  channelKey,
  onClose,
}: {
  guildId: string;
  channelKey: Key | null;
  onClose?: () => void;
}) {
  const { t } = useTranslation();
  const members = useGuildMembers(guildId);
  const guild = useChat((s) => s.guilds[guildId]);
  // My id differs per server, so compare against my id at this guild's server.
  const myId = useMyIdAt(guildId);
  const [target, setTarget] = useState<User | null>(null);
  const [card, setCard] = useState<{ user: User; anchor: Anchor } | null>(null);
  const blocked = useChat((s) => s.privacy?.blocked);
  const statuses = usePresence((s) => s.statuses);
  // Large guilds: whoever is online is listed even if not paged in yet.
  const server = guild?.server ?? "";
  const onlineIds = Object.keys(statuses)
    .filter((k) => k.startsWith(`${server}|`))
    .map((k) => k.slice(server.length + 1))
    .sort();
  useEnsureMembers(guild ? guildId : null, onlineIds);
  const viewers = useChannelViewers(guildId, channelKey);
  const sees = useMemo(() => viewerTest(viewers), [viewers]);
  useEnsureMembers(guild ? guildId : null, viewers?.only?.slice(0, VIEWERS_LOADED) ?? []);

  if (!guild) return null;
  const { canKick, canBan } = moderation(guild, myId, { id: "" });
  // The server enforces the role hierarchy; here we only hide hopeless cases.
  const moderatable = (user: User) => moderation(guild, myId, user).allowed;
  const sorted = (members ?? []).filter((m) => sees(m.user.id)).sort((a, b) => a.user.display_name.localeCompare(b.user.display_name));
  const total = Math.max(viewers && !isOpen(viewers) ? viewers.count : (guild.member_count ?? 0), sorted.length);
  const isOnline = (userId: string) => !!statuses[keyOf(guild.server, userId)];
  const groups = [
    { id: "online", list: sorted.filter((m) => isOnline(m.user.id)) },
    { id: "offline", list: sorted.filter((m) => !isOnline(m.user.id)) },
  ].filter((g) => g.list.length > 0);
  const roleName = (id: string) => guild.roles.find((r) => r.id === id)?.name;
  // Members whose account lives on another server than this guild.
  const remoteServer = (handle: string) => {
    const server = handle.slice(handle.indexOf(":") + 1);
    return server && server !== guild.server ? server : null;
  };

  const title = t("members.title", { count: total });
  const content = (
    <>
      {groups.map((group) => {
        // In a large guild not every offline member is loaded yet.
        const count = group.id === "offline" ? total - (groups[0]?.id === "online" ? groups[0].list.length : 0) : group.list.length;
        return (
        <section key={group.id} aria-label={t(`members.${group.id}`, { count })}>
          <h4 className="member-group muted small">{t(`members.${group.id}`, { count })}</h4>
          <ul>
            {group.list.map((m) => {
              const roles = m.roles.map(roleName).filter(Boolean).join(", ");
              const remote = remoteServer(m.user.handle);
              return (
                <MemberRow key={m.user.id} guildKey={guildId} user={m.user} className={`has-nameplate ${isOnline(m.user.id) ? "" : "member-offline"}`}>
                  <Nameplate user={m.user} />
                  <button type="button" className="member-open" onClick={(e) => setCard({ user: m.user, anchor: e.currentTarget.getBoundingClientRect() })}>
                    <PresenceAvatar server={guild.server} name={m.user.display_name} user={m.user} size={28} />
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
                      <Icon name="more" size={16} />
                    </button>
                  )}
                </MemberRow>
              );
            })}
          </ul>
        </section>
        );
      })}
      <MoreMembers guildKey={guildId} loaded={sorted.length} total={total} />
      {card && (
        <UserCard
          user={card.user}
          anchor={card.anchor}
          onClose={() => setCard(null)}
          onModerate={
            moderatable(card.user)
              ? () => {
                  setTarget(card.user);
                  setCard(null);
                }
              : undefined
          }
        />
      )}
      {target && (
        <ModerateMemberModal guild={guild} user={target} canKick={canKick} canBan={canBan} onClose={() => setTarget(null)} />
      )}
    </>
  );
  if (onClose) {
    return (
      <Modal title={title} className="members-drawer" onClose={onClose}>
        <div className="member-list">{content}</div>
      </Modal>
    );
  }
  return (
    <aside className="member-list" aria-label={title}>
      <h3 className="section-title">{title}</h3>
      {content}
    </aside>
  );
}
