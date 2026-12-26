// Push notifications in the Android app. The native half
// (src-tauri/plugins/rookla-push) registers with Firebase Cloud Messaging or
// a UnifiedPush distributor, decrypts pushes and shows them, also while the
// app is closed. This module registers the resulting endpoint with the home
// server (the device belongs to this login session), opens tapped
// notifications and tells the native side which channel is on screen.
// While pushes reach the device, the web client shows no notifications of
// its own (they would come twice).

import { addPluginListener, invoke, type PluginListener } from "@tauri-apps/api/core";
import { useEffect } from "react";
import { useTranslation } from "react-i18next";
import { create } from "zustand";

import { deletePushDevice, registerPushDevice, type PushDevice, type PushRegistration } from "../api/push";
import type { PushKind } from "../api/types";
import { isAndroidApp } from "../external";
import { keyOf, serverOf, useChat, type ChannelRead, type Key } from "./chat";
import { useNarrow, usePane } from "./mobile";
import { useSession } from "./session";

const PLUGIN = "rookla-push";
/** The user's choice on this device: "off", "fcm", "unifiedpush"; unset = automatic. */
const MODE_KEY = "rookla.push";
/** The UnifiedPush distributor chosen last. */
const DISTRIBUTOR_KEY = "rookla.push.distributor";
/** How long a distributor may take to hand out an endpoint. */
const REGISTER_TIMEOUT_MS = 30_000;

export interface Distributor {
  /** Package name of the distributor app. */
  id: string;
  name: string;
}

interface NativeRegistration extends PushRegistration {
  distributor: string | null;
}

interface NativeStatus {
  /** This build has a Firebase project. */
  fcm: boolean;
  /** Installed UnifiedPush distributors. */
  distributors: Distributor[];
  registration: NativeRegistration | null;
}

export type PushChoice = { kind: "off" } | { kind: "fcm" } | { kind: "unifiedpush"; distributor: string };

interface PushState {
  status: NativeStatus | null;
  /** The device as registered with the home server. */
  device: PushDevice | null;
  error: string | null;
  /** Message of the last failed `choosePush` ("notifications_denied", "timeout", …). */
  lastFailure: string | null;
}

export const usePush = create<PushState>(() => ({ status: null, device: null, error: null, lastFailure: null }));

/**
 * Called on sign-out: the registration belongs to the signed-in account and
 * must not keep the next account's local notifications quiet. The device
 * itself also stops receiving, in case the server can't be told now; the
 * next sign-in registers it again.
 */
export async function forgetPushDevice(): Promise<void> {
  if (usePush.getState().device) usePush.setState({ device: null });
  if (isAndroidApp()) await plugin("unregister").catch((err: unknown) => console.warn("[push] unregister failed", err));
}

/** Whether pushes reach this device; the web client then doesn't notify itself. */
export function pushActive(): boolean {
  return usePush.getState().device !== null;
}

function plugin<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  return invoke<T>(`plugin:${PLUGIN}|${command}`, args);
}

function storedMode(): PushKind | "off" | null {
  try {
    const mode = localStorage.getItem(MODE_KEY);
    return mode === "off" || mode === "fcm" || mode === "unifiedpush" ? mode : null;
  } catch {
    return null;
  }
}

function storeChoice(choice: PushChoice): void {
  try {
    localStorage.setItem(MODE_KEY, choice.kind);
    if (choice.kind === "unifiedpush") localStorage.setItem(DISTRIBUTOR_KEY, choice.distributor);
  } catch {
    // Not persisted; applies until the app restarts.
  }
}

/** The distributor to use without asking: the one chosen last, else any. */
export function pickDistributor(distributors: Distributor[]): Distributor | undefined {
  let last: string | null = null;
  try {
    last = localStorage.getItem(DISTRIBUTOR_KEY);
  } catch {
    // Not known.
  }
  return distributors.find((d) => d.id === last) ?? distributors[0];
}

/** Push kinds the home server offers (READY), or null before it. */
function homeKinds(): PushKind[] | null {
  const chat = useChat.getState();
  return chat.homeServer ? (chat.pushKinds[chat.homeServer] ?? null) : null;
}

export async function refreshPushStatus(): Promise<NativeStatus> {
  const status = await plugin<NativeStatus>("status");
  usePush.setState({ status });
  return status;
}

async function notificationsAllowed(): Promise<boolean> {
  if (!("Notification" in window)) return false;
  if (Notification.permission === "default") await Notification.requestPermission();
  return Notification.permission === "granted";
}

/**
 * The plugin rejects with `{message, code}` objects, not Errors; keeps their
 * text (e.g. Firebase's reason) instead of "[object Object]".
 */
export function nativeError(err: unknown): Error {
  if (err instanceof Error) return err;
  if (typeof err === "object" && err !== null) {
    const { message, code } = err as { message?: unknown; code?: unknown };
    const text = typeof message === "string" && message ? message : null;
    const tag = typeof code === "string" && code ? code : null;
    if (text || tag) return new Error(text && tag ? `${tag}: ${text}` : (text ?? tag ?? ""));
    try {
      return new Error(JSON.stringify(err));
    } catch {
      // Fall through to String().
    }
  }
  return new Error(String(err));
}

function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("timeout")), ms);
    promise.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (err: unknown) => {
        clearTimeout(timer);
        reject(nativeError(err));
      },
    );
  });
}

/** Sends the registration to the home server (again: it moves to this session). */
async function announce(registration: NativeRegistration): Promise<void> {
  const api = useSession.getState().api;
  if (!api) return;
  const previous = usePush.getState().device;
  const device = await registerPushDevice(api, registration);
  // Signed out (or into another account) meanwhile: not this session's device.
  if (useSession.getState().api !== api) return;
  // Stored before the next await, which a sign-out could overtake.
  usePush.setState({ device, error: null });
  // Lets the native side report a new endpoint while the app is closed.
  await plugin("announced", { apiUrl: api.apiBaseUrl }).catch(() => {});
  if (previous && previous.id !== device.id) await deletePushDevice(api, previous.id).catch(() => {});
}

async function forget(): Promise<void> {
  const api = useSession.getState().api;
  const device = usePush.getState().device;
  usePush.setState({ device: null });
  if (api && device) await deletePushDevice(api, device.id).catch(() => {});
}

async function registerNative(choice: Exclude<PushChoice, { kind: "off" }>): Promise<NativeRegistration> {
  return withTimeout(plugin<NativeRegistration>("register", { ...choice }), REGISTER_TIMEOUT_MS);
}

/** Changes how this device gets pushes (from the settings). */
export async function choosePush(choice: PushChoice): Promise<void> {
  storeChoice(choice);
  usePush.setState({ lastFailure: null });
  try {
    if (choice.kind === "off") {
      await forget();
      await plugin("unregister");
    } else {
      if (!(await notificationsAllowed())) throw new Error("notifications_denied");
      await announce(await registerNative(choice));
    }
  } catch (err) {
    const error = nativeError(err);
    usePush.setState({ lastFailure: error.message });
    // The old registration may be gone: then the app notifies by itself.
    const status = await refreshPushStatus().catch(() => null);
    if (status && !status.registration) await forget();
    throw error;
  }
  await refreshPushStatus().catch(() => {});
}

/**
 * On start (after the home server's READY): keeps the server's copy of the
 * registration current, or sets pushes up automatically the first time.
 */
async function syncPush(kinds: PushKind[]): Promise<void> {
  const mode = storedMode();
  if (mode === "off") return;
  const status = await refreshPushStatus();
  let registration = status.registration;
  if (registration && !kinds.includes(registration.kind)) registration = null;
  if (!registration) {
    const fcm = status.fcm && kinds.includes("fcm");
    const distributor = kinds.includes("unifiedpush") ? pickDistributor(status.distributors) : undefined;
    let choice: PushChoice | null = null;
    if (fcm && mode !== "unifiedpush") choice = { kind: "fcm" };
    else if (distributor) choice = { kind: "unifiedpush", distributor: distributor.id };
    else if (fcm) choice = { kind: "fcm" };
    if (!choice || !(await notificationsAllowed())) return;
    registration = await registerNative(choice);
    storeChoice(choice);
    await refreshPushStatus().catch(() => {});
  }
  await announce(registration);
}

/** Channels read to the end that weren't before (or weren't known yet). */
export function newlyRead(before: Record<Key, ChannelRead>, now: Record<Key, ChannelRead>): Key[] {
  const read = (r: ChannelRead | undefined) =>
    !!r?.lastReadId && (!r.lastMessageId || BigInt(r.lastReadId) >= BigInt(r.lastMessageId));
  return Object.keys(now).filter((key) => now[key] !== before[key] && read(now[key]) && !read(before[key]));
}

/** Opens the channel of a tapped notification. */
function openTarget(target: { server: string; channelId: string; guildId?: string }): void {
  const key = keyOf(target.server, target.channelId);
  const chat = useChat.getState();
  if (target.guildId) chat.select(keyOf(target.server, target.guildId), key);
  else chat.select("@me", key);
}

interface OpenedEvent {
  server: string;
  channelId: string;
  guildId?: string;
}

/** Wires the Android push plugin up; does nothing elsewhere. Used once by the shell. */
export function usePushSetup(): void {
  const android = isAndroidApp();
  const { t, i18n } = useTranslation();
  const ready = useChat((s) => s.me !== null);
  const kinds = useChat((s) => (s.homeServer ? s.pushKinds[s.homeServer] : undefined));
  const channelKey = useChat((s) => s.selection.channelId);
  const pane = usePane((s) => s.pane);
  const narrow = useNarrow();

  // Notification texts and channel names in the app's language.
  useEffect(() => {
    if (!android) return;
    void plugin("configure", {
      labels: {
        encrypted: t("notifications.encryptedMessage"),
        attachment: t("notifications.attachment"),
        call: t("voice.callingYou"),
        you: t("push.you"),
        messagesChannel: t("push.messagesChannel"),
        callsChannel: t("push.callsChannel"),
      },
    }).catch((err: unknown) => console.warn("[push] configure failed", err));
  }, [android, t, i18n.resolvedLanguage]);

  // Read here or on another device: its notification goes.
  useEffect(() => {
    if (!android) return;
    return useChat.subscribe((now, before) => {
      if (now.readStates === before.readStates) return;
      for (const key of newlyRead(before.readStates, now.readStates)) {
        void plugin("clear", { server: serverOf(key), channelId: key.slice(key.lastIndexOf("|") + 1) }).catch(() => {});
      }
    });
  }, [android]);

  // Endpoint changes (new FCM token, new distributor endpoint).
  useEffect(() => {
    if (!android) return;
    let listener: PluginListener | undefined;
    let closed = false;
    void addPluginListener<{ registration: NativeRegistration | null }>(PLUGIN, "registration", (e) => {
      if (storedMode() === "off" || !homeKinds()) return;
      const run = e.registration ? announce(e.registration) : forget();
      void run.catch((err: unknown) => usePush.setState({ error: nativeError(err).message }));
      void refreshPushStatus().catch(() => {});
    })
      .then((l) => (closed ? void l.unregister() : (listener = l)))
      .catch((err: unknown) => console.warn("[push] listener failed", err));
    return () => {
      closed = true;
      void listener?.unregister();
    };
  }, [android]);

  // Register once the home server said which kinds it offers.
  useEffect(() => {
    if (!android || !ready || !kinds) return;
    void syncPush(kinds).catch((err: unknown) => {
      console.warn("[push] setup failed", err);
      usePush.setState({ error: nativeError(err).message });
    });
  }, [android, ready, kinds]);

  // Tapped notifications: the one the app was started with, then live ones.
  useEffect(() => {
    if (!android || !ready) return;
    let listener: PluginListener | undefined;
    let closed = false;
    void plugin<{ target: OpenedEvent | null }>("take_opened")
      .then(({ target }) => target && openTarget(target))
      .catch(() => {});
    void addPluginListener<OpenedEvent>(PLUGIN, "opened", (target) => {
      openTarget(target);
      void plugin("take_opened").catch(() => {});
    })
      .then((l) => (closed ? void l.unregister() : (listener = l)))
      .catch((err: unknown) => console.warn("[push] listener failed", err));
    return () => {
      closed = true;
      void listener?.unregister();
    };
  }, [android, ready]);

  // The channel on screen gets no notifications (and its old ones go).
  useEffect(() => {
    if (!android) return;
    const visible = channelKey && (!narrow || pane === "content");
    const args = visible
      ? { server: serverOf(channelKey), channelId: channelKey.slice(channelKey.lastIndexOf("|") + 1) }
      : {};
    void plugin("focus", args).catch(() => {});
  }, [android, channelKey, pane, narrow]);
}
