// Loading attachments and avatars as object URLs. Everything goes through
// the API with the user's token (attachments from the channel's server,
// avatars from the user's own home server), never via plain <img src>
// to other hosts.

import { useEffect, useState } from "react";

import type { ApiClient } from "../api/client";
import { avatarPath, downloadAttachment, mediaUrl, uploadLimits } from "../api/files";
import type { Attachment, UploadLimits, User } from "../api/types";
import { decryptFile } from "../e2ee/files";
import type { FileRef } from "../e2ee/payload";
import { useSession } from "./session";

/** Image types shown inline (others are only offered for download). */
export const INLINE_IMAGES = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/** Whether a file is played in the page (`video`, `audio`) or not (null). */
export function mediaKind(type: string): "video" | "audio" | null {
  if (/^video\/[a-z0-9.+-]+$/.test(type)) return "video";
  if (/^audio\/[a-z0-9.+-]+$/.test(type)) return "audio";
  return null;
}

/**
 * The type a downloaded file is given. Images and media can be rendered
 * by <img>/<video>/<audio>, which never run scripts; everything else stays
 * opaque bytes.
 */
function displayType(type: string): string {
  return INLINE_IMAGES.includes(type) || mediaKind(type) ? type : "application/octet-stream";
}

const blobs = new Map<string, Promise<Blob>>();

function cached(key: string, load: () => Promise<Blob>): Promise<Blob> {
  let p = blobs.get(key);
  if (!p) {
    p = load();
    p.catch(() => blobs.delete(key));
    blobs.set(key, p);
  }
  return p;
}

/** The bytes of an attachment (decrypted if `ref` is given), cached. */
export function loadAttachmentBlob(api: ApiClient, attachment: Attachment, ref?: FileRef): Promise<Blob> {
  return cached(`${api.serverName}|${attachment.id}`, () =>
    downloadAttachment(api, attachment.id).then(async (blob) => {
      if (!ref) return new Blob([blob], { type: displayType(attachment.content_type) });
      const plain = await decryptFile(await blob.arrayBuffer(), ref.key, ref.iv);
      return new Blob([plain], { type: displayType(ref.type) });
    }),
  );
}

/** Whether a preview image exists for an attachment. */
export function hasThumbnail(attachment: Attachment, ref?: FileRef): boolean {
  return ref ? !!ref.thumb : !!attachment.thumbnail;
}

/** The preview image of an attachment (server-made, or decrypted). */
export function loadThumbnailBlob(api: ApiClient, attachment: Attachment, ref?: FileRef): Promise<Blob> {
  return cached(`${api.serverName}|${attachment.id}|thumb`, async () => {
    if (!ref) return api.requestBlob(`/attachments/${attachment.id}/thumbnail`);
    if (!ref.thumb) throw new Error("no thumbnail");
    const blob = await downloadAttachment(api, ref.thumb.id);
    return new Blob([await decryptFile(await blob.arrayBuffer(), ref.key, ref.thumb.iv)]);
  });
}

const urls = new Map<string, string>();

/** An object URL for `load()` (null while loading, "error" on failure). */
function useBlobUrl(key: string, load: () => Promise<Blob>, enabled: boolean): string | null | "error" {
  const [state, setState] = useState<{ key: string; url: string | "error" } | null>(() =>
    urls.has(key) ? { key, url: urls.get(key)! } : null,
  );
  useEffect(() => {
    if (!enabled || urls.has(key)) return;
    let cancelled = false;
    load()
      .then((blob) => {
        const url = urls.get(key) ?? URL.createObjectURL(blob);
        urls.set(key, url);
        if (!cancelled) setState({ key, url });
      })
      .catch(() => !cancelled && setState({ key, url: "error" }));
    return () => {
      cancelled = true;
    };
    // `load` changes identity every render; `key` identifies what it loads.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, enabled]);
  if (urls.has(key)) return urls.get(key)!;
  return state && state.key === key ? state.url : null;
}

/** An object URL for an attachment (null while loading / "error"). */
export function useAttachmentUrl(api: ApiClient, attachment: Attachment, ref: FileRef | undefined, enabled: boolean): string | null | "error" {
  return useBlobUrl(`${api.serverName}|${attachment.id}`, () => loadAttachmentBlob(api, attachment, ref), enabled);
}

/** An object URL for an attachment's preview image. */
export function useThumbnailUrl(api: ApiClient, attachment: Attachment, ref: FileRef | undefined, enabled: boolean): string | null | "error" {
  return useBlobUrl(`${api.serverName}|${attachment.id}|thumb`, () => loadThumbnailBlob(api, attachment, ref), enabled);
}

const streams = new Map<string, Promise<{ url: string; expires: number }>>();
/** Stream URLs are renewed when less than this is left. */
const STREAM_MARGIN_MS = 30 * 60 * 1000;

/** A media URL for an unencrypted attachment, cached while it is valid. */
function streamUrl(api: ApiClient, attachment: Attachment): Promise<string> {
  const key = `${api.serverName}|${attachment.id}`;
  const load = () => {
    const p = mediaUrl(api, attachment.id).then((m) => ({
      url: `${api.apiBaseUrl}${m.path}`,
      expires: Date.parse(m.expires_at),
    }));
    p.catch(() => streams.delete(key));
    streams.set(key, p);
    return p;
  };
  const cachedUrl = streams.get(key);
  return (cachedUrl ?? load()).then((s) => (s.expires - Date.now() > STREAM_MARGIN_MS ? s : load())).then((s) => s.url);
}

/**
 * A URL for <video>/<audio>: unencrypted files stream from the server
 * (the player fetches ranges itself); encrypted ones are downloaded and
 * decrypted completely first.
 */
export function useMediaUrl(api: ApiClient, attachment: Attachment, ref: FileRef | undefined, enabled: boolean): string | null | "error" {
  const blobUrl = useAttachmentUrl(api, attachment, ref, enabled && !!ref);
  const [state, setState] = useState<{ key: string; url: string | "error" } | null>(null);
  const key = `${api.serverName}|${attachment.id}`;
  useEffect(() => {
    if (!enabled || ref) return;
    let cancelled = false;
    streamUrl(api, attachment)
      .then((url) => !cancelled && setState({ key, url }))
      .catch(() => !cancelled && setState({ key, url: "error" }));
    return () => {
      cancelled = true;
    };
    // `attachment` changes identity with every message update; `key` identifies it.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, enabled, !!ref]);
  if (ref) return blobUrl;
  return state && state.key === key ? state.url : null;
}

/** Saves an attachment to disk. */
export async function saveAttachment(api: ApiClient, attachment: Attachment, ref?: FileRef): Promise<void> {
  saveBlob(await loadAttachmentBlob(api, attachment, ref), ref?.name ?? attachment.filename);
}

/** Saves a file to disk via a temporary link. */
export function saveBlob(blob: Blob, name: string): void {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.rel = "noopener";
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

const limits = new Map<string, Promise<UploadLimits | null>>();

/** Forgets cached limits (storage use changes with every upload). */
export function refreshUploadLimits(server: string) {
  limits.delete(server);
}

export function useUploadLimits(api: ApiClient, version = 0): UploadLimits | null {
  const [value, setValue] = useState<{ server: string; limits: UploadLimits | null } | null>(null);
  useEffect(() => {
    let p = limits.get(api.serverName);
    if (!p) {
      p = uploadLimits(api).catch(() => null);
      limits.set(api.serverName, p);
    }
    let cancelled = false;
    void p.then((l) => !cancelled && setValue({ server: api.serverName, limits: l }));
    return () => {
      cancelled = true;
    };
  }, [api, version]);
  return value && value.server === api.serverName ? value.limits : null;
}

const avatars = new Map<string, Promise<string | null>>();

/** Object URL of a user's avatar, loaded through the home server. */
export function useAvatarUrl(user: Pick<User, "handle" | "avatar"> | undefined): string | null {
  const home = useSession((s) => s.api);
  const path = user && home ? avatarPath(home.serverName, user) : null;
  const [state, setState] = useState<{ path: string; url: string | null } | null>(null);
  useEffect(() => {
    if (!path || !home) return;
    let p = avatars.get(path);
    if (!p) {
      p = home
        .requestBlob(path)
        .then((blob) => (blob.type.startsWith("image/") ? URL.createObjectURL(blob) : null))
        .catch(() => null);
      avatars.set(path, p);
    }
    let cancelled = false;
    void p.then((url) => !cancelled && setState({ path, url }));
    return () => {
      cancelled = true;
    };
  }, [path, home]);
  return state && state.path === path ? state.url : null;
}

/**
 * Object URL of a guild's icon, loaded from the guild's own server with
 * that server's token (only members may load it).
 */
export function useGuildIconUrl(server: string, guildId: string, hash: string | null | undefined): string | null {
  const api = useSession((s) => s.clients[server] ?? (s.api?.serverName === server ? s.api : null));
  const path = hash && api ? `/guilds/${guildId}/icon/${hash}` : null;
  const cacheKey = path ? `${server}|${path}` : null;
  const [state, setState] = useState<{ key: string; url: string | null } | null>(null);
  useEffect(() => {
    if (!path || !cacheKey || !api) return;
    let p = avatars.get(cacheKey);
    if (!p) {
      p = api
        .requestBlob(path)
        .then((blob) => (blob.type.startsWith("image/") ? URL.createObjectURL(blob) : null))
        .catch(() => null);
      avatars.set(cacheKey, p);
    }
    let cancelled = false;
    void p.then((url) => !cancelled && setState({ key: cacheKey, url }));
    return () => {
      cancelled = true;
    };
  }, [path, cacheKey, api]);
  return state && state.key === cacheKey ? state.url : null;
}

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(bytes < 10 * 1024 ? 1 : 0)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  return `${(bytes / 1024 / 1024 / 1024).toFixed(1)} GB`;
}
