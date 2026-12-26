// Mentions. On the wire a user is `<@id>` and a role `<@&id>` (ids of the
// server hosting the channel); `@everyone` and `@here` are plain words.
// While typing, users see `@Display Name` (or the handle when names are
// ambiguous) and `@Role`; `toWire` converts on send.

import type { Id, Message, Role, User } from "./api/types";
import { mentionedIds } from "./markdown";

const NOT_WORD = "(?![\\p{L}\\p{N}_])";
const NO_WORD_BEFORE = "(?<![\\p{L}\\p{N}_])";

/** Whether `content` mentions the user (not inside code or escaped). */
export function mentionsUser(content: string, userId: Id | undefined): boolean {
  return !!userId && content.includes(`<@${userId}>`) && mentionedIds(content).users.has(userId);
}

/**
 * Whether a message mentions me: directly, via `@everyone`, via one of my
 * roles, or via `@here` (only counts for live messages: `@here` reached
 * whoever was connected when it was sent).
 */
export function mentionsMe(
  message: Pick<Message, "content" | "mention_everyone" | "mention_here" | "mention_roles">,
  myId: Id | undefined,
  myRoles: Id[] | undefined,
  live: boolean,
): boolean {
  if (mentionsUser(message.content, myId)) return true;
  if (message.mention_everyone || (live && message.mention_here)) return true;
  return !!message.mention_roles?.some((r) => myRoles?.includes(r));
}

/**
 * Whether a decrypted message mentions me. The server can't check
 * encrypted messages, so only direct mentions and mentions of roles that
 * anyone may mention count (`@everyone`/`@here` don't).
 */
export function encryptedMentionsMe(
  body: string,
  myId: Id | undefined,
  myRoles: Id[] | undefined,
  roles: Role[],
): boolean {
  if (mentionsUser(body, myId)) return true;
  if (!body.includes("<@&")) return false;
  const ids = mentionedIds(body);
  return roles.some((r) => r.mentionable && myRoles?.includes(r.id) && ids.roles.has(r.id));
}

/** Who can be mentioned in a channel. */
export interface MentionContext {
  users: User[];
  /** Roles of the guild (without @everyone); empty in DMs. */
  roles: Role[];
}

export type MentionTarget =
  | { kind: "user"; user: User }
  | { kind: "role"; role: Role }
  | { kind: "everyone" }
  | { kind: "here" };

/** Words that mention many people: never the name of one user or role. */
const RESERVED = ["everyone", "here"];

/**
 * How a user is written while typing: `@Display Name` if no other user or
 * role shares that name (or it is `everyone` or `here`), else the unique handle (`@bob:server`).
 */
export function typedName(user: User, ctx: MentionContext): string {
  const clash =
    RESERVED.includes(user.display_name) ||
    ctx.users.some((u) => u !== user && u.id !== user.id && u.display_name === user.display_name) ||
    ctx.roles.some((r) => r.name === user.display_name);
  return clash ? user.handle : `@${user.display_name}`;
}

const typedRole = (role: Role) => (RESERVED.includes(role.name) ? `<@&${role.id}>` : `@${role.name}`);

export function typedTarget(target: MentionTarget, ctx: MentionContext): string {
  switch (target.kind) {
    case "user":
      return typedName(target.user, ctx);
    case "role":
      return typedRole(target.role);
    default:
      return `@${target.kind}`;
  }
}

const escapeRe = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/** Converts typed mentions of known users and roles to wire format. */
export function toWire(text: string, ctx: MentionContext): string {
  const tokens = new Map<string, string>();
  // Roles first: a user named like a role is typed by handle instead.
  for (const r of ctx.roles) if (!tokens.has(`@${r.name}`)) tokens.set(`@${r.name}`, `<@&${r.id}>`);
  for (const u of ctx.users) {
    tokens.set(u.handle, `<@${u.id}>`);
    tokens.set(typedName(u, ctx), `<@${u.id}>`);
  }
  tokens.delete("@everyone");
  tokens.delete("@here");
  if (tokens.size === 0) return text;
  // Longest first, so "@Ann Lee" wins over "@Ann"; a mention must not be
  // directly followed or preceded by a letter or digit.
  const alternatives = [...tokens.keys()].sort((a, b) => b.length - a.length).map(escapeRe);
  const re = new RegExp(`${NO_WORD_BEFORE}(${alternatives.join("|")})${NOT_WORD}`, "gu");
  return text.replace(re, (token) => tokens.get(token)!);
}

/** Converts wire mentions back to typed form (for editing). */
export function fromWire(content: string, ctx: MentionContext): string {
  return content.replace(/<@(&?)(\d+)>/g, (raw, role: string, id: string) => {
    if (role) {
      const r = ctx.roles.find((x) => x.id === id);
      return r ? typedRole(r) : raw;
    }
    const user = ctx.users.find((u) => u.id === id);
    return user ? typedName(user, ctx) : raw;
  });
}

/**
 * The mention being typed at the caret: an `@` at the start or after
 * whitespace, followed by non-space characters up to the caret.
 */
export function activeMention(text: string, caret: number): { start: number; query: string } | null {
  const before = text.slice(0, caret);
  const m = /(^|\s)@([^\s@]*)$/u.exec(before);
  if (!m) return null;
  return { start: before.length - m[2]!.length - 1, query: m[2]! };
}

function searchable(target: MentionTarget): string[] {
  switch (target.kind) {
    case "user":
      return [target.user.display_name.toLowerCase(), target.user.handle.toLowerCase().slice(1)];
    case "role":
      return [target.role.name.toLowerCase()];
    default:
      return [target.kind];
  }
}

const label = (t: MentionTarget) =>
  t.kind === "user" ? t.user.display_name : t.kind === "role" ? t.role.name : t.kind;

/** Targets matching a typed query, best matches first. */
export function matchCandidates(query: string, targets: MentionTarget[], limit = 8): MentionTarget[] {
  const q = query.toLowerCase();
  return targets
    .map((target) => {
      const [main, alt] = searchable(target);
      const score = main!.startsWith(q)
        ? 0
        : alt?.startsWith(q)
          ? 1
          : main!.includes(q) || alt?.includes(q)
            ? 2
            : -1;
      return { target, score };
    })
    .filter((x) => x.score >= 0)
    .sort((a, b) => a.score - b.score || label(a.target).localeCompare(label(b.target)))
    .slice(0, limit)
    .map((x) => x.target);
}
