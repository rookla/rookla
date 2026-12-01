// Safety numbers for verifying contacts' devices (Signal-style).
//
// Each user contributes 30 digits derived from their handle and the
// signature keys of all their devices; the two halves are ordered by
// handle, so both people see the same 60 digits. Any added, removed or
// swapped device key changes the number.

const VERSION = "rookla-safety-v1";
const ITERATIONS = 5200;
const QR_PREFIX = "rookla-verify:1:";

async function sha512(data: Uint8Array): Promise<Uint8Array> {
  return new Uint8Array(await crypto.subtle.digest("SHA-512", data as BufferSource));
}

function concat(a: Uint8Array, b: Uint8Array): Uint8Array {
  const out = new Uint8Array(a.length + b.length);
  out.set(a);
  out.set(b, a.length);
  return out;
}

/** 30 digits for one user. Key order does not matter. */
export async function userDigits(handle: string, signatureKeys: string[]): Promise<string> {
  const keys = [...new Set(signatureKeys)].sort();
  const data = new TextEncoder().encode(`${VERSION}\0${handle}\0${keys.join(",")}`);
  let hash = await sha512(data);
  for (let i = 1; i < ITERATIONS; i++) hash = await sha512(concat(hash, data));
  let digits = "";
  for (let chunk = 0; chunk < 6; chunk++) {
    // 5 bytes -> a 40-bit number -> 5 decimal digits.
    let n = 0;
    for (let i = 0; i < 5; i++) n = n * 256 + hash[chunk * 5 + i]!;
    digits += String(n % 100000).padStart(5, "0");
  }
  return digits;
}

export interface Party {
  handle: string;
  keys: string[];
}

/** The 60-digit safety number of two users, identical for both. */
export async function safetyNumber(a: Party, b: Party): Promise<string> {
  const [first, second] = a.handle < b.handle ? [a, b] : [b, a];
  return (await userDigits(first.handle, first.keys)) + (await userDigits(second.handle, second.keys));
}

/** "12345 67890 …" in groups of five. */
export function formatSafetyNumber(digits: string): string[] {
  return digits.match(/.{5}/g) ?? [];
}

/** Text encoded in the QR code. */
export function qrPayload(a: string, b: string, digits: string): string {
  const [first, second] = a < b ? [a, b] : [b, a];
  return `${QR_PREFIX}${first}|${second}:${digits}`;
}

export type ScanResult = "match" | "mismatch" | "other_people" | "invalid";

/** Compares a scanned QR code with our own view of the same pair. */
export function checkScan(scanned: string, a: string, b: string, digits: string): ScanResult {
  if (!scanned.startsWith(QR_PREFIX)) return "invalid";
  const rest = scanned.slice(QR_PREFIX.length);
  const sep = rest.lastIndexOf(":");
  if (sep < 0) return "invalid";
  const [first, second] = a < b ? [a, b] : [b, a];
  if (rest.slice(0, sep) !== `${first}|${second}`) return "other_people";
  return rest.slice(sep + 1) === digits ? "match" : "mismatch";
}

export type VerificationStatus = "unverified" | "verified" | "changed";

/**
 * Verified when every current device key was verified before; "changed"
 * when the contact was verified but has a key we haven't seen.
 * Removed devices don't matter.
 */
export function verificationStatus(verifiedKeys: string[] | undefined, currentKeys: string[]): VerificationStatus {
  if (!verifiedKeys) return "unverified";
  return currentKeys.every((k) => verifiedKeys.includes(k)) ? "verified" : "changed";
}
