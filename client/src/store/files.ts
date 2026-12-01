// Loading attachments and avatars as object URLs. Everything goes through
// the API with the user's token (attachments from the channel's server,
// avatars from the user's own home server), never via plain <img src>
// to other hosts.

import { useEffect, useState } from "react";

import type { ApiClient } from "../api/client";
import { avatarPath, downloadAttachment, uploadLimits } from "../api/files";
import type { Attachment, UploadLimits, User } from "../api/types";
import { decryptFile } from "../e2ee/files";
import type { FileRef } from "../e2ee/payload";
import { useSession } from "./session";

/** Image types shown inline (others are only offered for download). */
export const INLINE_IMAGES = ["image/png", "image/jpeg", "image/gif", "image/webp"];

const blobs = new Map<string, Promise<Blob>>();

/** The bytes of an attachment (decrypted if `ref` is given), cached. */
export function loadAttachmentBlob(api: ApiClient, attachment: Attachment, ref?: FileRef): Promise<Blob> {
  const key = `${api.serverName}|${attachment.id}`;
  let p = blobs.get(key);
  if (!p) {
    p = downloadAttachment(api, attachment.id).then(async (blob) => {
      if (!ref) return blob;
      const plain = await decryptFile(await blob.arrayBuffer(), ref.key, ref.iv);
      // The sender's type is only trusted for inline images.
      return new Blob([plain], { type: INLINE_IMAGES.includes(ref.type) ? ref.type : "application/octet-stream" });
    });
    p.catch(() => blobs.delete(key));
    blobs.set(key, p);
  }
  return p;
}

const urls = new Map<string, string>();

/** An object URL for an inline image attachment (or null while loading / on error). */
export function useAttachmentUrl(api: ApiClient, attachment: Attachment, ref: FileRef | undefined, enabled: boolean): string | null | "error" {
  const key = `${api.serverName}|${attachment.id}`;
  const [state, setState] = useState<{ key: string; url: string | "error" } | null>(() =>
    urls.has(key) ? { key, url: urls.get(key)! } : null,
  );
  useEffect(() => {
    if (!enabled || urls.has(key)) return;
    let cancelled = false;
    loadAttachmentBlob(api, attachment, ref)
      .then((blob) => {
        const url = URL.createObjectURL(blob);
        urls.set(key, url);
        if (!cancelled) setState({ key, url });
      })
      .catch(() => !cancelled && setState({ key, url: "error" }));
    return () => {
      cancelled = true;
    };
  }, [api, attachment, ref, key, enabled]);
  if (urls.has(key)) return urls.get(key)!;
  return state && state.key === key ? state.url : null;
}

/** Saves an attachment to disk via a temporary link. */
export async function saveAttachment(api: ApiClient, attachment: Attachment, ref?: FileRef): Promise<void> {
  const blob = await loadAttachmentBlob(api, attachment, ref);
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = ref?.name ?? attachment.filename;
  a.rel = "noopener";
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

const limits = new Map<string, Promise<UploadLimits | null>>();

export function useUploadLimits(api: ApiClient): UploadLimits | null {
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
  }, [api]);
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

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(bytes < 10 * 1024 ? 1 : 0)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  return `${(bytes / 1024 / 1024 / 1024).toFixed(1)} GB`;
}
