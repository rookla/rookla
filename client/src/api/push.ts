// Push devices of the current session (`/users/@me/push-devices`, home
// server only). See docs/PROTOCOL.md "Push notifications".

import type { ApiClient } from "./client";
import type { PushKind } from "./types";

export interface PushDevice {
  id: string;
  kind: PushKind;
  created_at: string;
  current: boolean;
}

export interface PushRegistration {
  kind: PushKind;
  /** FCM registration token or UnifiedPush endpoint URL. */
  endpoint: string;
  /** Uncompressed P-256 public key, base64url. */
  p256dh: string;
  /** 16-byte authentication secret, base64url. */
  auth: string;
}

export function registerPushDevice(api: ApiClient, r: PushRegistration): Promise<PushDevice> {
  return api.request("POST", "/users/@me/push-devices", {
    kind: r.kind,
    endpoint: r.endpoint,
    p256dh: r.p256dh,
    auth: r.auth,
  });
}

export function listPushDevices(api: ApiClient): Promise<PushDevice[]> {
  return api.request("GET", "/users/@me/push-devices");
}

export function deletePushDevice(api: ApiClient, id: string): Promise<void> {
  return api.request("DELETE", `/users/@me/push-devices/${id}`);
}
