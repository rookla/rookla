import type { Role } from "./api/types";

/** `0xRRGGBB` as a CSS colour, or undefined for "no colour" (0). */
export function roleColorCss(color: number | undefined): string | undefined {
  return color ? `#${(color & 0xffffff).toString(16).padStart(6, "0")}` : undefined;
}

/** Parses `#rrggbb` from a colour input into `0xRRGGBB`. */
export function parseRoleColor(hex: string): number {
  const n = Number.parseInt(hex.replace(/^#/, ""), 16);
  return Number.isFinite(n) ? n & 0xffffff : 0;
}

/** Colour of the highest role with a colour among `memberRoles`. */
export function memberColor(memberRoles: string[] | undefined, roles: Role[]): string | undefined {
  if (!memberRoles?.length) return undefined;
  let best: Role | undefined;
  for (const role of roles) {
    if (role.color && memberRoles.includes(role.id) && (!best || role.position > best.position)) best = role;
  }
  return roleColorCss(best?.color);
}

/**
 * New order (bottom to top, as the reorder endpoint expects) after moving
 * `roleId` to `targetIndex` in the top-to-bottom display list. `@everyone`
 * (id === guildId) is never part of it.
 */
export function reorderedRoleIds(roles: Role[], guildId: string, roleId: string, targetIndex: number): string[] {
  const display = roles
    .filter((r) => r.id !== guildId)
    .slice()
    .sort((a, b) => b.position - a.position || a.id.localeCompare(b.id))
    .map((r) => r.id);
  const from = display.indexOf(roleId);
  if (from < 0) return display.reverse();
  display.splice(from, 1);
  display.splice(Math.max(0, Math.min(targetIndex, display.length)), 0, roleId);
  return display.reverse();
}

/** What the rank helpers need to know about a guild. */
interface RankedGuild {
  id: string;
  owner_id: string;
  roles: Role[];
}

/**
 * A member's rank, as the server compares it: the owner outranks
 * everyone, everybody else ranks at their highest role (0 with none).
 */
export function rankOf(
  guild: RankedGuild,
  userId: string | undefined,
  memberRoles: string[] | undefined,
): number {
  if (userId && userId === guild.owner_id) return Number.POSITIVE_INFINITY;
  let top = 0;
  for (const role of guild.roles) {
    if (role.id !== guild.id && memberRoles?.includes(role.id))
      top = Math.max(top, role.position);
  }
  return top;
}
