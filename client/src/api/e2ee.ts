// REST calls for end-to-end encryption (see docs/PROTOCOL.md, "E2EE").

import type { ApiClient } from "./client";
import type {
  BackupEntry,
  BackupInfo,
  Channel,
  ClaimedKeyPackage,
  CommitResponse,
  Device,
  DeviceRef,
  GroupState,
  Id,
  Message,
  PendingWelcome,
  PublicDevice,
} from "./types";

// ----------------------------------------------- devices (home server)

export const listDevices = (api: ApiClient) => api.request<Device[]>("GET", "/users/@me/devices");

export const registerDevice = (api: ApiClient, name: string, signatureKey: string) =>
  api.request<Device>("POST", "/users/@me/devices", { name, signature_key: signatureKey });

export const deleteDevice = (api: ApiClient, deviceId: Id) =>
  api.request<void>("DELETE", `/users/@me/devices/${deviceId}`);

export const uploadKeyPackages = (
  api: ApiClient,
  deviceId: Id,
  keyPackages: string[],
  lastResort?: string,
) =>
  api.request<Device>("POST", `/users/@me/devices/${deviceId}/key-packages`, {
    key_packages: keyPackages,
    last_resort: lastResort ?? null,
  });

// --------------------------------------- channels (hosting server)

export const enableEncryption = (api: ApiClient, channelId: Id) =>
  api.request<Channel>("POST", `/channels/${channelId}/encryption`);

export const groupState = (api: ApiClient, channelId: Id) =>
  api.request<GroupState>("GET", `/channels/${channelId}/mls`);

/** Users allowed in a channel's group (DM participants or channel viewers). */
export const channelMembers = (api: ApiClient, channelId: Id) =>
  api.request<string[]>("GET", `/channels/${channelId}/mls/members`);

/**
 * Devices of a channel's participants. `answered`: users whose home server
 * answered, so their list is complete (possibly empty).
 */
export const channelDeviceQuery = (api: ApiClient, channelId: Id) =>
  api
    .request<{ devices: PublicDevice[]; answered?: string[] }>("POST", `/channels/${channelId}/mls/devices`, {
      users: [],
    })
    .then((r) => ({ devices: r.devices, answered: r.answered }));

export const channelDevices = (api: ApiClient, channelId: Id) =>
  channelDeviceQuery(api, channelId).then((r) => r.devices);

export const claimKeyPackages = (
  api: ApiClient,
  channelId: Id,
  exclude: DeviceRef | null,
  users: string[] = [],
) =>
  api
    .request<{ key_packages: ClaimedKeyPackage[] }>("POST", `/channels/${channelId}/mls/claim`, {
      users,
      exclude_device: exclude,
    })
    .then((r) => r.key_packages);

export interface CommitBody {
  commit: string;
  group_info: string;
  welcome: string | null;
  welcome_recipients: DeviceRef[];
}

export const submitCommit = (api: ApiClient, channelId: Id, body: CommitBody, deviceId: Id) =>
  api.request<CommitResponse>("POST", `/channels/${channelId}/mls/commit`, {
    ...body,
    device_id: deviceId,
  });

export const sendEncrypted = (
  api: ApiClient,
  channelId: Id,
  data: string,
  deviceId: Id,
  nonce: string,
  /** Tells the server this only edits an earlier message (not unread). */
  edit = false,
  /** Encrypted attachments referenced by the message. */
  attachments: Id[] = [],
  /** Franking tag of the body. */
  frankingTag?: string,
) =>
  api.request<Message>("POST", `/channels/${channelId}/messages`, {
    encrypted: { data, device_id: deviceId, edit, attachments, franking_tag: frankingTag },
    nonce,
  });

/** Messages after `after`, oldest first. */
export const messagesAfter = (api: ApiClient, channelId: Id, after: Id, limit = 100) =>
  api.request<Message[]>(
    "GET",
    `/channels/${channelId}/messages?${new URLSearchParams({ after, limit: String(limit) })}`,
  );

export const listWelcomes = (api: ApiClient) =>
  api.request<PendingWelcome[]>("GET", "/users/@me/mls/welcomes");

export const deleteWelcome = (api: ApiClient, id: Id) =>
  api.request<void>("DELETE", `/users/@me/mls/welcomes/${id}`);

// ------------------------------------------------ backup (home server)

export const getBackup = (api: ApiClient) => api.request<BackupInfo>("GET", "/users/@me/backup");

export const createBackup = (api: ApiClient, keyCheck: string) =>
  api.request<BackupInfo>("PUT", "/users/@me/backup", { key_check: keyCheck });

export const deleteBackup = (api: ApiClient) => api.request<void>("DELETE", "/users/@me/backup");

export const uploadBackup = (api: ApiClient, version: Id, entries: BackupEntry[]) =>
  api.request<void>("PUT", "/users/@me/backup/entries", { version, entries });

/** Drops backed-up copies of deleted messages (no backup key needed). */
export const deleteBackupEntries = (api: ApiClient, server: string, channelId: Id, messageIds: Id[]) =>
  api.request<void>("DELETE", "/users/@me/backup/entries", { server, channel_id: channelId, message_ids: messageIds });

/** Encrypted messages deleted in a channel after the cursor `after`, oldest first. */
export const deletedMessages = (api: ApiClient, channelId: Id, after = 0) =>
  api.request<{ id: number; message_id: Id }[]>("GET", `/channels/${channelId}/mls/deleted?after=${after}`);

export const backupEntries = (api: ApiClient, server: string, channelId: Id, before?: Id) => {
  const q = new URLSearchParams({ server, channel_id: channelId, limit: "500" });
  if (before) q.set("before", before);
  return api.request<BackupEntry[]>("GET", `/users/@me/backup/entries?${q}`);
};
