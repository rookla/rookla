// The right-click menu of a person, wherever they appear: member list,
// message authors and mentions, DMs, voice channels.

import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";

import { hasPermission, Permission, type User } from "../api/types";
import { useChat, type GuildEntry, type Key } from "../store/chat";
import { callUser, openDmWith, useCanCall, useIsBlocked } from "../store/privacy";
import { AccountModal } from "./account/AccountModal";
import { errorText } from "./common";
import { alertDialog } from "./dialogs";
import { ContextMenuHost, copyText, MenuItem, useMenuHost, type Point } from "./Menu";
import { ModerateMemberModal } from "./moderation/ModerateMemberModal";
import { toggleBlock, UserCard } from "./UserCard";

/** Whether the viewer may kick or ban `user` in `guild` (the server enforces the hierarchy). */
export function moderation(guild: GuildEntry | undefined, myId: string | undefined, user: Pick<User, "id">) {
  const canKick = !!guild && hasPermission(guild.my_permissions, Permission.KICK_MEMBERS);
  const canBan = !!guild && hasPermission(guild.my_permissions, Permission.BAN_MEMBERS);
  const allowed = (canKick || canBan) && user.id !== myId && user.id !== guild?.owner_id;
  return { canKick, canBan, allowed };
}

/**
 * Profile, message, call, copy address, moderate and block. `guildKey` is the
 * guild the user is seen in (for moderation); `children` go before the
 * block entry (e.g. voice actions).
 */
export function UserMenuItems({ user, guildKey, children }: { user: User; guildKey?: Key; children?: ReactNode }) {
  const { t } = useTranslation();
  const host = useMenuHost();
  const me = useChat((s) => s.me);
  const guild = useChat((s) => (guildKey ? s.guilds[guildKey] : undefined));
  const myId = useChat((s) => (guild ? s.meByServer[guild.server]?.id : undefined));
  const blocked = useIsBlocked(user.handle);
  const canCall = useCanCall(user.handle);
  const self = me?.handle === user.handle;
  const mod = moderation(guild, myId, user);

  const moderate = () =>
    host?.openDialog((done) => (
      <ModerateMemberModal guild={guild!} user={user} canKick={mod.canKick} canBan={mod.canBan} onClose={done} />
    ));
  const attempt = (fn: () => Promise<unknown>) =>
    void fn().catch((err: unknown) => alertDialog(t("common.error"), errorText(t, err)));

  return (
    <>
      <MenuItem
        onSelect={() =>
          host?.openDialog((done) => (
            <UserCard user={user} onClose={done} onModerate={mod.allowed ? moderate : undefined} />
          ))
        }
      >
        {t("contextMenu.profile")}
      </MenuItem>
      {self && (
        <MenuItem onSelect={() => host?.openDialog((done) => <AccountModal initialTab="profile" onClose={done} />)}>
          {t("userMenu.profile")}
        </MenuItem>
      )}
      {!self && !blocked && (
        <MenuItem onSelect={() => attempt(() => openDmWith(user.handle))}>{t("privacy.message")}</MenuItem>
      )}
      {!self && !blocked && canCall && (
        <MenuItem onSelect={() => attempt(() => callUser(user.handle))}>{t("contextMenu.call")}</MenuItem>
      )}
      <MenuItem onSelect={() => copyText(user.handle)}>{t("contextMenu.copyHandle")}</MenuItem>
      {children}
      {!self && <hr />}
      {mod.allowed && <MenuItem onSelect={moderate}>{t("privacy.moderate")}</MenuItem>}
      {!self && (
        <MenuItem danger={!blocked} onSelect={() => attempt(() => toggleBlock(t, user, blocked))}>
          {blocked ? t("privacy.unblock") : t("privacy.block")}
        </MenuItem>
      )}
    </>
  );
}

/** A person's right-click menu at `at`. */
export function UserMenu({
  user,
  guildKey,
  at,
  onDone,
  children,
}: {
  user: User;
  guildKey?: Key;
  at: Point;
  onDone: () => void;
  children?: ReactNode;
}) {
  const { t } = useTranslation();
  return (
    <ContextMenuHost at={at} label={t("contextMenu.user", { name: user.display_name })} onDone={onDone}>
      <UserMenuItems user={user} guildKey={guildKey}>
        {children}
      </UserMenuItems>
    </ContextMenuHost>
  );
}
