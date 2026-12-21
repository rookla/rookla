// The app's commands (src-tauri/src/lib.rs) and their types.

import { invoke } from "@tauri-apps/api/core";
import type { TFunction } from "i18next";

export type Registration = "open" | "invite" | "closed";
export type Federation = "open" | "allowlist" | "closed";
export type Phase = "not_configured" | "stopped" | "starting" | "running" | "stopping" | "error";

export interface SettingsView {
  mode: "internet" | "lan";
  domain: string | null;
  acme_email: string | null;
  lan_host: string | null;
  admin: string;
  registration: Registration;
  federation: Federation;
  federation_allowlist: string[];
  federation_blocklist: string[];
  voice: boolean;
  upnp: boolean;
  upnp_gateway: string | null;
  https_port: number;
  backup_daily: boolean;
  backup_keep: number;
  forward_ports: string;
  setup_done: boolean;
}

export type TlsStatus =
  | { state: "pending" }
  | { state: "ready" }
  | { state: "self_signed" }
  | { state: "error"; detail: string };

export interface UpnpStatus {
  state: "off" | "searching" | "ok" | "partial" | "failed";
  gateway: string | null;
  external_ip: string | null;
  local_ip: string | null;
  mapped: string[];
  ipv6_open: string[];
  error: string | null;
}

export interface Status {
  phase: Phase;
  error: string | null;
  public_url: string | null;
  server_name: string | null;
  lan: boolean;
  voice: boolean;
  tls: TlsStatus;
  upnp: UpnpStatus;
  fingerprint: string | null;
  started_at: number | null;
  voice_available: boolean;
}

export interface AppInfo {
  settings: SettingsView | null;
  status: Status;
  lan_addresses: string[];
  autostart: boolean;
  version: string;
  /** Whether this build checks for updates (release builds). */
  updates: boolean;
  data_dir: string;
}

/** Result of `check_for_updates`; an available update is offered in a dialog. */
export type UpdateOutcome = "disabled" | "busy" | "up_to_date" | "offered";

export interface Check {
  id: string;
  level: "ok" | "warn" | "fail";
  code: string;
  params: Record<string, string>;
}

export interface BackupInfo {
  name: string;
  path: string;
  size: number;
  created: number;
  automatic: boolean;
}

export interface LogLine {
  seq: number;
  at_ms: number;
  source: "host" | "postgres" | "server" | "livekit";
  text: string;
}

export interface SetupRequest {
  mode: "internet" | "lan";
  domain?: string;
  acme_email?: string;
  lan_host?: string;
  https_port?: number;
  admin: string;
  password: string;
  registration: Registration;
  federation?: Federation;
  voice: boolean;
}

export interface SettingsUpdate {
  registration: Registration;
  federation: Federation;
  /** Server names separated by commas, spaces or line breaks. */
  federation_allowlist: string;
  federation_blocklist: string;
  voice: boolean;
  upnp: boolean;
  upnp_gateway: string | null;
  backup_daily: boolean;
  backup_keep: number;
  acme_email: string | null;
}

/** An error from a command: `code` is translated as `errors.<code>`. */
export class CmdError extends Error {
  constructor(
    public readonly code: string,
    message: string,
  ) {
    super(message);
  }
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    if (e && typeof e === "object" && "code" in e) {
      const err = e as { code: string; message?: string };
      throw new CmdError(err.code, err.message ?? "");
    }
    throw new CmdError("failed", String(e));
  }
}

export const api = {
  info: () => call<AppInfo>("info"),
  setup: (req: SetupRequest) => call<void>("setup", { req }),
  start: () => call<void>("start"),
  stop: () => call<void>("stop"),
  selfTest: () => call<Check[]>("self_test"),
  checkRouter: (gateway: string | null) => call<Check[]>("check_router", { gateway }),
  createInvite: (maxUses: number | null, days: number | null) => call<string>("create_invite", { maxUses, days }),
  /** A password reset link for a local account (and optionally 2FA off). */
  recoverAccount: (username: string, disable2fa: boolean) => call<string>("recover_account", { username, disableTwoFactor: disable2fa }),
  updateSettings: (update: SettingsUpdate) => call<void>("update_settings", { update }),
  checkForUpdates: () => call<UpdateOutcome>("check_for_updates"),
  setAutostart: (enabled: boolean) => call<void>("set_autostart", { enabled }),
  backups: () => call<BackupInfo[]>("backups"),
  backupNow: () => call<string>("backup_now"),
  restoreBackup: () => call<boolean>("restore_backup", { path: null }),
  openBackupsFolder: () => call<void>("open_backups_folder"),
  openLogsFolder: () => call<void>("open_logs_folder"),
  openUrl: (url: string) => call<void>("open_url", { url }),
  logs: (since: number) => call<LogLine[]>("logs", { since }),
  quit: () => call<void>("quit"),
};

/** A translated error text. */
export function errorText(t: TFunction, e: unknown): string {
  const err = e instanceof CmdError ? e : new CmdError("failed", String(e));
  const key = `errors.${err.code}`;
  const text = t(key, { message: err.message });
  return text === key ? t("errors.failed", { message: err.message || err.code }) : text;
}
