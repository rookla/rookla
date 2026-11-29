// Plaintext format of encrypted messages and how decrypted messages are
// turned into what the chat shows. Pure functions, no crypto.

import type { DeviceRef, Id, Message } from "../api/types";

/** What travels inside an MLS application message. */
export type Payload =
  | { v: 1; type: "text"; body: string }
  /** Replaces the body of an earlier message by the same user. */
  | { v: 1; type: "edit"; target: Id; body: string };

const BODY_MAX = 4000;

export function encodePayload(payload: Payload): string {
  return JSON.stringify(payload);
}

export function decodePayload(text: string): Payload | null {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return null;
  }
  if (typeof value !== "object" || value === null) return null;
  const p = value as Record<string, unknown>;
  if (p.v !== 1 || typeof p.body !== "string" || p.body.length > BODY_MAX) return null;
  if (p.type === "text") return { v: 1, type: "text", body: p.body };
  if (p.type === "edit" && typeof p.target === "string" && /^\d+$/.test(p.target)) {
    return { v: 1, type: "edit", target: p.target, body: p.body };
  }
  return null;
}

/** Local result of decrypting one message. */
export interface Decrypted {
  /** Sender as authenticated by MLS. */
  sender?: DeviceRef;
  payload?: Payload;
  /** Stable error code if the message could not be decrypted. */
  error?: string;
}

/** A message ready to render. */
export interface DisplayMessage {
  message: Message;
  /** Text to show; `null` while undecryptable. */
  body: string | null;
  edited: boolean;
  /** Why `body` is missing: `pending` (not decrypted yet) or an error code. */
  problem?: string;
}

/**
 * Builds the visible message list of a channel. Plaintext messages are
 * shown as they are. For encrypted ones, commits are hidden, edits are
 * applied to their target (only from the same user) and hidden, and a
 * message whose MLS sender differs from the author the server claims is
 * flagged instead of shown.
 */
export function resolveMessages(
  items: Message[],
  decrypted: (id: Id) => Decrypted | undefined,
): DisplayMessage[] {
  const out: DisplayMessage[] = [];
  const index = new Map<Id, number>();
  for (const message of items) {
    const enc = message.encrypted;
    if (!enc) {
      index.set(message.id, out.length);
      out.push({ message, body: message.content, edited: message.edited_at !== null });
      continue;
    }
    if (enc.kind === "commit") continue;
    const d = decrypted(message.id);
    if (!d || (!d.payload && !d.error)) {
      index.set(message.id, out.length);
      out.push({ message, body: null, edited: false, problem: "pending" });
      continue;
    }
    if (d.error || !d.payload || !d.sender) {
      index.set(message.id, out.length);
      out.push({ message, body: null, edited: false, problem: d.error ?? "invalid_message" });
      continue;
    }
    if (d.sender.user !== message.author.handle) {
      index.set(message.id, out.length);
      out.push({ message, body: null, edited: false, problem: "sender_mismatch" });
      continue;
    }
    const payload = d.payload;
    if (payload.type === "edit") {
      const at = index.get(payload.target);
      const target = at === undefined ? undefined : out[at];
      if (target && target.body !== null && target.message.author.handle === d.sender.user) {
        out[at!] = { ...target, body: payload.body, edited: true };
      }
      continue;
    }
    index.set(message.id, out.length);
    out.push({ message, body: payload.body, edited: false });
  }
  return out;
}
