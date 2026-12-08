// Encryption of attachments in end-to-end encrypted channels: every file
// gets its own random AES-256-GCM key; key and IV travel inside the MLS
// message (see FileRef), the server only stores the ciphertext.

function toB64Url(bytes: Uint8Array): string {
  let bin = "";
  for (const b of bytes) bin += String.fromCharCode(b);
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function fromB64Url(text: string): Uint8Array<ArrayBuffer> {
  const bin = atob(text.replace(/-/g, "+").replace(/_/g, "/"));
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

export interface EncryptedFile {
  ciphertext: Blob;
  /** base64url, 32 bytes. */
  key: string;
  /** base64url, 12 bytes. */
  iv: string;
}

/**
 * Encrypts a file with a fresh key, or with `existingKey` (e.g. a thumbnail
 * under its file's key; every call uses a fresh IV).
 */
export async function encryptFile(data: ArrayBuffer, existingKey?: string): Promise<EncryptedFile> {
  const key = existingKey
    ? await crypto.subtle.importKey("raw", fromB64Url(existingKey), { name: "AES-GCM" }, true, ["encrypt"])
    : await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, true, ["encrypt"]);
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const ciphertext = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, key, data);
  const raw = new Uint8Array(await crypto.subtle.exportKey("raw", key));
  return { ciphertext: new Blob([ciphertext]), key: toB64Url(raw), iv: toB64Url(iv) };
}

/** Decrypts a file; throws if it was tampered with (GCM authentication). */
export async function decryptFile(ciphertext: ArrayBuffer, key: string, iv: string): Promise<ArrayBuffer> {
  const k = await crypto.subtle.importKey("raw", fromB64Url(key), { name: "AES-GCM" }, false, ["decrypt"]);
  return crypto.subtle.decrypt({ name: "AES-GCM", iv: fromB64Url(iv) }, k, ciphertext);
}
