import { create } from "zustand";

/**
 * Splits a search query into lower-case words and "quoted phrases", like
 * the server does. Every term must occur for a message to match.
 */
export function searchTerms(query: string): string[] {
  const terms: string[] = [];
  query.split('"').forEach((part, i) => {
    const parts = i % 2 === 1 ? [part.trim()] : part.split(/\s+/);
    for (const raw of parts) {
      const term = raw.toLowerCase();
      if (term && !terms.includes(term)) terms.push(term);
    }
  });
  return terms;
}

/** Whether every term occurs in one of the texts. */
export function matchesTerms(texts: string[], terms: string[]): boolean {
  const lower = texts.map((t) => t.toLowerCase());
  return terms.length > 0 && terms.every((term) => lower.some((t) => t.includes(term)));
}

/** Splits text into plain and matching parts, for highlighting. */
export function highlightParts(text: string, terms: string[]): { text: string; match: boolean }[] {
  const lower = text.toLowerCase();
  const marked = new Array<boolean>(text.length).fill(false);
  for (const term of terms) {
    if (!term) continue;
    for (let at = lower.indexOf(term); at !== -1; at = lower.indexOf(term, at + term.length)) {
      marked.fill(true, at, at + term.length);
    }
  }
  const parts: { text: string; match: boolean }[] = [];
  [...text].reduce((i, ch) => {
    const match = marked[i] ?? false;
    const last = parts[parts.length - 1];
    if (last && last.match === match) last.text += ch;
    else parts.push({ text: ch, match });
    return i + ch.length;
  }, 0);
  return parts;
}

/**
 * A short excerpt around the first match, so long messages still show
 * why they matched.
 */
export function excerpt(text: string, terms: string[], radius = 80): string {
  const flat = text.replace(/\s+/g, " ").trim();
  if (flat.length <= radius * 2) return flat;
  const lower = flat.toLowerCase();
  const hits = terms.map((t) => lower.indexOf(t)).filter((i) => i >= 0);
  const first = hits.length ? Math.min(...hits) : 0;
  const start = Math.max(0, first - radius);
  const end = Math.min(flat.length, start + radius * 2);
  return `${start > 0 ? "…" : ""}${flat.slice(start, end)}${end < flat.length ? "…" : ""}`;
}

/** A request to show one message, e.g. from a search result. */
export interface JumpTarget {
  channelKey: string;
  messageId: string;
}

interface JumpState {
  target: JumpTarget | null;
  jump: (target: JumpTarget | null) => void;
}

export const useJump = create<JumpState>((set) => ({
  target: null,
  jump: (target) => set({ target }),
}));
