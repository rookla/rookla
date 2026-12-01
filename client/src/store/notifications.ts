// Desktop/browser notifications and read tracking. Unread state itself
// lives in the chat store; this module decides what to notify about and
// acks channels the user is looking at.

import { useEffect, useState } from "react";
import { create } from "zustand";

import type { Message, User } from "../api/types";
import i18n from "../i18n";
import { mentionsUser, splitMentions } from "../mentions";
import { isUnread, keyOf, serverOf, useChat, type Key } from "./chat";
import { useSession } from "./session";

const PREF_KEY = "rookla.notifications";
const BODY_MAX = 160;
/** Acks of the open channel are batched for this long. */
const ACK_DELAY_MS = 800;

export type NotificationPermissionState = NotificationPermission | "unsupported";

interface NotificationState {
  /** The user wants notifications (stored per browser profile). */
  enabled: boolean;
  permission: NotificationPermissionState;
}

function supported(): boolean {
  return typeof window !== "undefined" && "Notification" in window;
}

function loadEnabled(): boolean {
  try {
    return localStorage.getItem(PREF_KEY) !== "off";
  } catch {
    return true;
  }
}

function currentPermission(): NotificationPermissionState {
  return supported() ? Notification.permission : "unsupported";
}

export const useNotifications = create<NotificationState>(() => ({
  enabled: loadEnabled(),
  permission: currentPermission(),
}));

/**
 * Re-reads the permission, which can change outside the app (site
 * settings) or become known late (the desktop app resolves it async).
 */
export function refreshNotificationPermission(): void {
  useNotifications.setState({ permission: currentPermission() });
}

/** Turns notifications on (asking the browser for permission) or off. */
export async function setNotificationsEnabled(enabled: boolean): Promise<void> {
  try {
    localStorage.setItem(PREF_KEY, enabled ? "on" : "off");
  } catch {
    // Not persisted; applies to this tab.
  }
  let permission = useNotifications.getState().permission;
  if (enabled && permission === "default") permission = await Notification.requestPermission();
  useNotifications.setState({ enabled, permission });
}

/** Whether the window is visible and focused (the user is looking). */
function looking(): boolean {
  return document.visibilityState === "visible" && document.hasFocus();
}

function displayText(message: Message, people: User[]): string {
  const text = splitMentions(message.content)
    .map((p) =>
      typeof p === "string" ? p : `@${people.find((u) => u.id === p.id)?.display_name ?? i18n.t("chat.unknownUser")}`,
    )
    .join("");
  return text.length > BODY_MAX ? `${text.slice(0, BODY_MAX - 1)}…` : text;
}

/**
 * Shows a notification for a new message if it's in a DM or mentions the
 * user, and the user isn't already looking at that channel.
 */
export function notifyMessage(server: string, message: Message): void {
  if (!useNotifications.getState().enabled || currentPermission() !== "granted") return;
  const chat = useChat.getState();
  const myId = chat.meByServer[server]?.id;
  if (!myId || message.author.id === myId || message.encrypted?.kind === "commit") return;
  if (chat.privacy?.blocked.includes(message.author.handle)) return;

  const key = keyOf(server, message.channel_id);
  if (chat.selection.channelId === key && looking()) return;
  const dm = chat.dms[key];
  const guild = dm ? undefined : Object.values(chat.guilds).find((g) => g.channels.some((c) => c.key === key));
  const channel = guild?.channels.find((c) => c.key === key);
  if (!dm && !channel) return;
  if (!dm && (message.encrypted || !mentionsUser(message.content, myId))) return;

  const people = dm?.recipients ?? (guild ? (chat.members[guild.key] ?? []).map((m) => m.user) : []);
  const author = message.author.display_name;
  const title = guild ? `${author} (#${channel?.name ?? ""}, ${guild.name})` : author;
  const body = message.encrypted ? i18n.t("notifications.encryptedMessage") : displayText(message, people);
  try {
    // The tag dedupes the same message across tabs.
    const n = new Notification(title, { body, tag: `rookla:${key}:${message.id}` });
    // (The desktop app's notifications don't report clicks.)
    n.onclick = () => {
      window.focus();
      useChat.getState().select(guild ? guild.key : "@me", key);
      n.close?.();
    };
  } catch {
    // Some platforms only allow notifications from a service worker.
  }
}

const pendingAcks = new Map<Key, ReturnType<typeof setTimeout>>();

/** Marks a channel read locally now and on its server shortly after. */
export function ackChannel(key: Key): void {
  const read = useChat.getState().readStates[key];
  const messageId = read?.lastMessageId;
  if (!messageId || !isUnread(read)) return;
  useChat.getState().markRead(key, messageId);
  clearTimeout(pendingAcks.get(key));
  pendingAcks.set(
    key,
    setTimeout(() => {
      pendingAcks.delete(key);
      const latest = useChat.getState().readStates[key]?.lastReadId ?? messageId;
      const server = serverOf(key);
      const { clients, api } = useSession.getState();
      const client = clients[server] ?? (api?.serverName === server ? api : undefined);
      void client?.ack(key.slice(server.length + 1), latest).catch(() => {});
    }, ACK_DELAY_MS),
  );
}

/** Tracks whether the window is visible and focused. */
function useLooking(): boolean {
  const [value, setValue] = useState(looking);
  useEffect(() => {
    const update = () => setValue(looking());
    window.addEventListener("focus", update);
    window.addEventListener("blur", update);
    document.addEventListener("visibilitychange", update);
    return () => {
      window.removeEventListener("focus", update);
      window.removeEventListener("blur", update);
      document.removeEventListener("visibilitychange", update);
    };
  }, []);
  return value;
}

/** Total unread mentions (incl. DM messages) across all servers. */
export function useTotalMentions(): number {
  return useChat((s) => Object.values(s.readStates).reduce((sum, r) => sum + (isUnread(r) ? r.mentions : 0), 0));
}

/**
 * Keeps the open channel read while the user looks at it, and shows the
 * mention count in the window title.
 */
export function useReadTracking(): void {
  const isLooking = useLooking();
  const channelKey = useChat((s) => s.selection.channelId);
  const unread = useChat((s) => (channelKey ? isUnread(s.readStates[channelKey]) : false));
  const total = useTotalMentions();

  useEffect(() => {
    if (channelKey && unread && isLooking) ackChannel(channelKey);
  }, [channelKey, unread, isLooking]);

  useEffect(() => {
    const base = i18n.t("app.name");
    document.title = total > 0 ? `(${total > 99 ? "99+" : total}) ${base}` : base;
  }, [total]);
}
