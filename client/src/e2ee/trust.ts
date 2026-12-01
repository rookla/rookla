// What the user trusts: verified contacts and acknowledged own devices.
// Stored encrypted on each device and, with a key backup, in the backup
// (reserved slot, see PROTOCOL.md) so all of the user's devices share it.

export interface TrustEntry {
  /** Verified signature keys; null once the verification was removed. */
  keys: string[] | null;
  /** ISO time of the last change; the newer entry wins when merging. */
  at: string;
}

export interface TrustDoc {
  v: 1;
  /** By contact handle. */
  verified: Record<string, TrustEntry>;
  /** Signature keys of own devices the user knows about. */
  ownDevices: string[];
}

export const emptyTrust = (): TrustDoc => ({ v: 1, verified: {}, ownDevices: [] });

/** Backup coordinates of the trust document (channel 0 is reserved). */
export const TRUST_SLOT = { channelId: "0", messageId: "1" } as const;

/** Combines two documents: newest entry per contact, union of devices. */
export function mergeTrust(a: TrustDoc, b: TrustDoc): TrustDoc {
  const verified: Record<string, TrustEntry> = { ...a.verified };
  for (const [handle, entry] of Object.entries(b.verified)) {
    const mine = verified[handle];
    if (!mine || entry.at > mine.at) verified[handle] = entry;
  }
  return { v: 1, verified, ownDevices: [...new Set([...a.ownDevices, ...b.ownDevices])].sort() };
}

export function sameTrust(a: TrustDoc, b: TrustDoc): boolean {
  return JSON.stringify(normalize(a)) === JSON.stringify(normalize(b));
}

function normalize(doc: TrustDoc): TrustDoc {
  const verified = Object.fromEntries(Object.entries(doc.verified).sort(([x], [y]) => (x < y ? -1 : 1)));
  return { v: 1, verified, ownDevices: [...doc.ownDevices].sort() };
}

/** Current verifications (without removed ones), by handle. */
export function verifiedKeys(doc: TrustDoc): Record<string, string[]> {
  const out: Record<string, string[]> = {};
  for (const [handle, entry] of Object.entries(doc.verified)) if (entry.keys) out[handle] = entry.keys;
  return out;
}

/** Parses a stored or downloaded document; null if it isn't one. */
export function parseTrust(value: unknown): TrustDoc | null {
  if (!value || typeof value !== "object") return null;
  const doc = value as Partial<TrustDoc>;
  if (doc.v !== 1 || typeof doc.verified !== "object" || !Array.isArray(doc.ownDevices)) return null;
  return { v: 1, verified: doc.verified ?? {}, ownDevices: doc.ownDevices.filter((k) => typeof k === "string") };
}
