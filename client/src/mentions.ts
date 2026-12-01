// User mentions. On the wire a mention is `<@id>` with the user id of the
// server hosting the channel. While typing, users see `@Display Name` (or
// the handle when names are ambiguous); `toWire` converts on send.

import type { Id, User } from "./api/types";

const WIRE = /<@(\d+)>/g;

export type MentionPart = string | { id: Id };

/** Splits message text into plain text and mentions. */
export function splitMentions(content: string): MentionPart[] {
  const parts: MentionPart[] = [];
  let last = 0;
  for (const m of content.matchAll(WIRE)) {
    if (m.index > last) parts.push(content.slice(last, m.index));
    parts.push({ id: m[1]! });
    last = m.index + m[0].length;
  }
  if (last < content.length) parts.push(content.slice(last));
  return parts;
}

export function mentionsUser(content: string, userId: Id | undefined): boolean {
  return !!userId && content.includes(`<@${userId}>`);
}

/**
 * How a user is written while typing: `@Display Name` if no other
 * candidate shares that name, else the unique handle (`@bob:server`).
 */
export function typedName(user: User, candidates: User[]): string {
  const same = candidates.filter((u) => u.display_name === user.display_name);
  return same.length > 1 ? user.handle : `@${user.display_name}`;
}

const escapeRe = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/** Converts typed mentions of known candidates to wire format. */
export function toWire(text: string, candidates: User[]): string {
  const tokens = new Map<string, Id>();
  for (const u of candidates) {
    tokens.set(u.handle, u.id);
    tokens.set(typedName(u, candidates), u.id);
  }
  if (tokens.size === 0) return text;
  // Longest first, so "@Ann Lee" wins over "@Ann"; a mention must not be
  // followed directly by a letter or digit ("@Annabelle" is not "@Ann").
  const alternatives = [...tokens.keys()].sort((a, b) => b.length - a.length).map(escapeRe);
  const re = new RegExp(`(?<![\\p{L}\\p{N}_])(${alternatives.join("|")})(?![\\p{L}\\p{N}_])`, "gu");
  return text.replace(re, (token) => `<@${tokens.get(token)}>`);
}

/** Converts wire mentions back to typed form (for editing). */
export function fromWire(content: string, candidates: User[]): string {
  return content.replace(WIRE, (raw, id: string) => {
    const user = candidates.find((u) => u.id === id);
    return user ? typedName(user, candidates) : raw;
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

/** Candidates matching a typed query, best matches first. */
export function matchCandidates(query: string, candidates: User[], limit = 8): User[] {
  const q = query.toLowerCase();
  const scored = candidates
    .map((u) => {
      const name = u.display_name.toLowerCase();
      const handle = u.handle.toLowerCase().slice(1);
      const score = name.startsWith(q) ? 0 : handle.startsWith(q) ? 1 : name.includes(q) || handle.includes(q) ? 2 : -1;
      return { u, score };
    })
    .filter((x) => x.score >= 0)
    .sort((a, b) => a.score - b.score || a.u.display_name.localeCompare(b.u.display_name));
  return scored.slice(0, limit).map((x) => x.u);
}
