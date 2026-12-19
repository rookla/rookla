// Attachments and avatars over the REST API. Uploads use XMLHttpRequest
// because fetch can't report upload progress.

import { ApiError, type ApiClient } from "./client";
import type { Attachment, Decoration, DecorationKind, ErrorBody, Guild, MediaUrl, OwnAttachment, UploadLimits, User } from "./types";

export interface UploadOptions {
  filename: string;
  /** Seconds until the file is deleted; undefined = server default. */
  expiresIn?: number;
  /** The body is ciphertext (encrypted channels). */
  encrypted: boolean;
  contentType?: string;
  onProgress?: (fraction: number) => void;
  signal?: AbortSignal;
}

function xhrUpload(url: string, token: string, method: string, body: Blob, opts: Partial<UploadOptions>): Promise<unknown> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open(method, url);
    xhr.setRequestHeader("Authorization", `Bearer ${token}`);
    xhr.setRequestHeader("Content-Type", opts.contentType || "application/octet-stream");
    xhr.upload.onprogress = (e) => {
      if (e.lengthComputable) opts.onProgress?.(e.loaded / e.total);
    };
    xhr.onload = () => {
      let data: unknown;
      try {
        data = xhr.responseText ? JSON.parse(xhr.responseText) : undefined;
      } catch {
        data = undefined;
      }
      if (xhr.status >= 200 && xhr.status < 300) return resolve(data);
      const err = (data ?? {}) as Partial<ErrorBody>;
      reject(new ApiError(xhr.status, err.code ?? "upload_failed", err.message ?? xhr.statusText));
    };
    xhr.onerror = () => reject(new ApiError(0, "network_error", "upload failed"));
    xhr.onabort = () => reject(new ApiError(0, "aborted", "upload cancelled"));
    opts.signal?.addEventListener("abort", () => xhr.abort());
    xhr.send(body);
  });
}

/** Uploads a file to a channel; send its id with a message afterwards. */
export async function uploadAttachment(api: ApiClient, channelId: string, data: Blob, opts: UploadOptions): Promise<Attachment> {
  const q = new URLSearchParams({ filename: opts.filename, encrypted: String(opts.encrypted) });
  if (opts.expiresIn) q.set("expires_in", String(opts.expiresIn));
  const url = `${api.apiBaseUrl}/channels/${channelId}/attachments?${q}`;
  return (await xhrUpload(url, await api.getAccessToken(), "POST", data, opts)) as Attachment;
}

export const uploadLimits = (api: ApiClient) => api.request<UploadLimits>("GET", "/attachments/limits");

/** The user's own files on a server, newest first (50 per page). */
export const ownAttachments = (api: ApiClient, before?: string) =>
  api.request<OwnAttachment[]>("GET", `/users/@me/attachments${before ? `?before=${before}` : ""}`);

/** Deletes one of the user's own files (for everyone). */
export const deleteAttachment = (api: ApiClient, id: string) => api.request<void>("DELETE", `/attachments/${id}`);

/** A short-lived URL to stream an (unencrypted) attachment with range requests. */
export const mediaUrl = (api: ApiClient, id: string) => api.request<MediaUrl>("POST", `/attachments/${id}/stream`);

/** The (possibly encrypted) bytes of an attachment. */
export const downloadAttachment = (api: ApiClient, id: string) => api.requestBlob(`/attachments/${id}`);

export async function setAvatar(api: ApiClient, image: Blob): Promise<User> {
  return (await xhrUpload(`${api.apiBaseUrl}/users/@me/avatar`, await api.getAccessToken(), "PUT", image, {
    contentType: image.type,
  })) as User;
}

export const removeAvatar = (api: ApiClient) => api.request<User>("DELETE", "/users/@me/avatar");

/** Uploads a decoration; only its creator can wear it until it is shared. */
export async function uploadDecoration(api: ApiClient, kind: DecorationKind, name: string, image: Blob): Promise<Decoration> {
  const q = new URLSearchParams({ kind, name });
  return (await xhrUpload(`${api.apiBaseUrl}/decorations?${q}`, await api.getAccessToken(), "POST", image, {
    contentType: image.type,
  })) as Decoration;
}

/** Uploads a guild icon (needs MANAGE_GUILD) to the guild's server. */
export async function setGuildIcon(api: ApiClient, guildId: string, image: Blob): Promise<Guild> {
  return (await xhrUpload(`${api.apiBaseUrl}/guilds/${guildId}/icon`, await api.getAccessToken(), "PUT", image, {
    contentType: image.type,
  })) as Guild;
}

/**
 * Path of a user's avatar at the viewer's home server: its own users
 * directly, everyone else through the home server's proxy.
 */
export function avatarPath(homeServer: string, user: Pick<User, "handle" | "avatar">): string | null {
  if (!user.avatar) return null;
  const sep = user.handle.indexOf(":");
  const localpart = user.handle.slice(1, sep);
  const server = user.handle.slice(sep + 1);
  if (server === homeServer) return `/avatars/${encodeURIComponent(localpart)}/${user.avatar}`;
  return `/avatar-proxy?handle=${encodeURIComponent(user.handle)}&hash=${user.avatar}`;
}
