// Plaintext format of encrypted messages and how decrypted messages are
// turned into what the chat shows. Pure functions, no crypto.

import type { DeviceRef, Id, Message } from "../api/types";

/**
 * A file sent in an encrypted channel: the server stores the ciphertext
 * under `id`; name, type and key only travel inside the encrypted message.
 */
export interface FileRef {
  id: Id;
  name: string;
  type: string;
  size: number;
  /** AES-256-GCM key and IV (base64url). */
  key: string;
  iv: string;
  /** Image size in pixels. */
  w?: number;
  h?: number;
  /** An encrypted preview image (same key, own IV), sent as attachment too. */
  thumb?: { id: Id; iv: string; size: number };
}

/**
 * What travels inside an MLS application message. `fk` is the message's
 * franking key: the sender also sends `HMAC(fk, body)` to the server in
 * the clear (`franking_tag`), recipients check it, and a report reveals
 * body and key so the server can verify what the author sent.
 */
export type Payload =
  | { v: 1; type: "text"; body: string; files?: FileRef[]; fk?: string }
  /** Replaces the body of an earlier message by the same user. */
  | { v: 1; type: "edit"; target: Id; body: string; fk?: string };

const BODY_MAX = 4000;

export function encodePayload(payload: Payload): string {
  return JSON.stringify(payload);
}

const B64URL = /^[A-Za-z0-9_-]+$/;
const FILES_MAX = 10;
const NAME_MAX = 200;
const TYPE_MAX = 100;

function dimension(v: unknown): boolean {
  return typeof v === "number" && Number.isSafeInteger(v) && v > 0 && v <= 100_000;
}

/** A file name within the limit, keeping its extension. */
function shortName(name: string): string {
  if (name.length <= NAME_MAX) return name;
  const extension = /\.[^.]{1,20}$/.exec(name)?.[0] ?? "";
  return name.slice(0, NAME_MAX - extension.length - 1) + "…" + extension;
}

/**
 * The payload as recipients accept it: they drop a whole message that breaks
 * a limit. Null if it can't be made to fit (the text is too long).
 */
export function fitPayload(payload: Payload): Payload | null {
  if (payload.type !== "text" || !payload.files) return decodePayload(encodePayload(payload));
  const files = payload.files.map((f) => {
    const { w, h, ...file } = f;
    const size = dimension(w) && dimension(h) ? { w, h } : {};
    return { ...file, name: shortName(f.name), type: f.type.length <= TYPE_MAX ? f.type : "", ...size };
  });
  return decodePayload(encodePayload({ ...payload, files }));
}

/** Validates file references; null if invalid, [] if absent. */
function decodeFiles(value: unknown): FileRef[] | null {
  if (value === undefined) return [];
  if (!Array.isArray(value) || value.length > FILES_MAX) return null;
  const out: FileRef[] = [];
  for (const item of value) {
    if (typeof item !== "object" || item === null) return null;
    const f = item as Record<string, unknown>;
    const ok =
      typeof f.id === "string" &&
      /^\d{1,20}$/.test(f.id) &&
      typeof f.name === "string" &&
      f.name.length <= NAME_MAX &&
      typeof f.type === "string" &&
      f.type.length <= TYPE_MAX &&
      typeof f.size === "number" &&
      Number.isSafeInteger(f.size) &&
      f.size >= 0 &&
      typeof f.key === "string" &&
      f.key.length === 43 &&
      B64URL.test(f.key) &&
      typeof f.iv === "string" &&
      f.iv.length === 16 &&
      B64URL.test(f.iv);
    if (!ok) return null;
    const ref: FileRef = { id: f.id as string, name: f.name as string, type: f.type as string, size: f.size as number, key: f.key as string, iv: f.iv as string };
    if (f.w !== undefined || f.h !== undefined) {
      if (!dimension(f.w) || !dimension(f.h)) return null;
      ref.w = f.w as number;
      ref.h = f.h as number;
    }
    if (f.thumb !== undefined) {
      const t = f.thumb as Record<string, unknown> | null;
      const thumbOk =
        typeof t === "object" &&
        t !== null &&
        typeof t.id === "string" &&
        /^\d{1,20}$/.test(t.id) &&
        typeof t.iv === "string" &&
        t.iv.length === 16 &&
        B64URL.test(t.iv) &&
        typeof t.size === "number" &&
        Number.isSafeInteger(t.size) &&
        t.size >= 0;
      if (!thumbOk) return null;
      ref.thumb = { id: t.id as string, iv: t.iv as string, size: t.size as number };
    }
    out.push(ref);
  }
  return out;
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
  if (p.fk !== undefined && !(typeof p.fk === "string" && p.fk.length === 43 && B64URL.test(p.fk))) return null;
  const fk = p.fk === undefined ? {} : { fk: p.fk as string };
  if (p.type === "text") {
    const files = decodeFiles(p.files);
    if (files === null) return null;
    return files.length ? { v: 1, type: "text", body: p.body, files, ...fk } : { v: 1, type: "text", body: p.body, ...fk };
  }
  if (p.type === "edit" && typeof p.target === "string" && /^\d+$/.test(p.target)) {
    return { v: 1, type: "edit", target: p.target, body: p.body, ...fk };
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
  /** Franking tag computed from the payload's `fk` and body. */
  franking?: string;
}

/** A message ready to render. */
export interface DisplayMessage {
  message: Message;
  /** Text to show; `null` while undecryptable. */
  body: string | null;
  /** Files of an encrypted message (keys inside). */
  files?: FileRef[];
  edited: boolean;
  /** Why `body` is missing: `pending` (not decrypted yet) or an error code. */
  problem?: string;
  /**
   * Sent without encryption: `before` the first encrypted message, or
   * `after` it, which only a misbehaving server can produce.
   */
  plaintext?: "before" | "after";
  /** What a report needs to prove `body`: the message it came from and its franking key. */
  franking?: { message: Id; key: string };
}

/**
 * Builds the visible message list of a channel. Plaintext messages are
 * shown as they are and marked as such. For encrypted ones, commits are hidden, edits are
 * applied to their target (only from the same user) and hidden, and a
 * message whose MLS sender differs from the author the server claims is
 * flagged instead of shown, as is one whose franking tag doesn't match
 * its body (the server could not verify a report of it).
 */
export function resolveMessages(
  items: Message[],
  decrypted: (id: Id) => Decrypted | undefined,
): DisplayMessage[] {
  const out: DisplayMessage[] = [];
  const index = new Map<Id, number>();
  let encryptedBefore = false;
  for (const message of items) {
    const enc = message.encrypted;
    if (!enc) {
      index.set(message.id, out.length);
      out.push({
        message,
        body: message.content,
        edited: message.edited_at !== null,
        plaintext: encryptedBefore ? "after" : "before",
      });
      continue;
    }
    encryptedBefore = true;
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
    const tag = enc.franking_tag;
    const frankingOk = (tag ?? null) === (d.franking ?? null);
    const franking = payload.fk && tag ? { message: message.id, key: payload.fk } : undefined;
    if (payload.type === "edit") {
      const at = index.get(payload.target);
      const target = at === undefined ? undefined : out[at];
      if (frankingOk && target && target.body !== null && target.message.author.handle === d.sender.user) {
        out[at!] = { ...target, body: payload.body, edited: true, franking };
      }
      continue;
    }
    index.set(message.id, out.length);
    if (!frankingOk) {
      out.push({ message, body: null, edited: false, problem: "franking_mismatch" });
      continue;
    }
    out.push({ message, body: payload.body, edited: false, files: payload.files, franking });
  }
  return out;
}
