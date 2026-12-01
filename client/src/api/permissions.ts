import { CHANNEL_SCOPED, Permission, type PermissionName } from "./types";

/** Permissions shown in role editors, in display order. */
export const ROLE_PERMISSIONS: PermissionName[] = [
  "VIEW_CHANNELS",
  "SEND_MESSAGES",
  "ATTACH_FILES",
  "READ_HISTORY",
  "CREATE_INVITE",
  "MENTION_EVERYONE",
  "CONNECT",
  "SPEAK",
  "VIDEO",
  "MANAGE_MESSAGES",
  "MANAGE_CHANNELS",
  "MANAGE_ROLES",
  "MANAGE_GUILD",
  "KICK_MEMBERS",
  "BAN_MEMBERS",
  "MUTE_MEMBERS",
  "MOVE_MEMBERS",
  "ADMINISTRATOR",
];

/** Permissions that can be overwritten per channel, in display order. */
export const CHANNEL_PERMISSIONS: PermissionName[] = ROLE_PERMISSIONS.filter(
  (name) => (Permission[name] & CHANNEL_SCOPED) !== 0n,
);

export function hasBit(perms: string, name: PermissionName): boolean {
  return (BigInt(perms) & Permission[name]) !== 0n;
}

export function toggleBit(perms: string, name: PermissionName, on: boolean): string {
  const p = BigInt(perms);
  return String(on ? p | Permission[name] : p & ~Permission[name]);
}

export type OverwriteState = "allow" | "inherit" | "deny";

export function overwriteState(allow: string, deny: string, name: PermissionName): OverwriteState {
  if (hasBit(deny, name)) return "deny";
  if (hasBit(allow, name)) return "allow";
  return "inherit";
}

/** Returns new allow/deny sets with `name` set to `state`. */
export function setOverwriteState(
  allow: string,
  deny: string,
  name: PermissionName,
  state: OverwriteState,
): { allow: string; deny: string } {
  return {
    allow: toggleBit(allow, name, state === "allow"),
    deny: toggleBit(deny, name, state === "deny"),
  };
}
