// Desktop/browser notifications and read tracking. Unread state itself
// lives in the chat store; this module decides what to notify about, acks
// channels the user is looking at and finds mentions in encrypted
// channels (which the server can't see).

import { useEffect, useState } from "react";
import { create } from "zustand";

import type { Id, Message } from "../api/types";
import type { Payload } from "../e2ee/payload";
import i18n from "../i18n";
import { mentionedIds, parseMarkdown, toPlainText } from "../markdown";
import { encryptedMentionsMe, mentionsMe, type MentionContext } from "../mentions";
import { welcomeText } from "../welcome";
import { doNotDisturb } from "./presence";
import { pushActive } from "./push";
import {
  channelPrefs,
  guildOfChannel,
  isUnread,
  keyOf,
  serverOf,
  unreadView,
  useChat,
  type ChannelEntry,
  type Key,
} from "./chat";
import { findChannel, isLive, openEncryptedChannel, setDecryptListener, useE2ee } from "./e2ee";
import { ensureMembers } from "./members";
import { openChannel, useOpenChannel } from "./mobile";
import { useSession } from "./session";

const PREF_KEY = "rookla.notifications";
const LOCAL_MENTIONS_KEY = "rookla.localMentions";
const BODY_MAX = 160;
/** Acks of the open channel are batched for this long. */
const ACK_DELAY_MS = 800;
/** Decrypted messages older than this don't notify (catch-up after a pause). */
const NOTIFY_MAX_AGE_MS = 5 * 60 * 1000;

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

/** Who can be mentioned in a channel, from what the store knows. */
function contextOf(key: Key): MentionContext {
  const chat = useChat.getState();
  const dm = chat.dms[key];
  if (dm) return { users: dm.recipients ?? [], roles: [] };
  const guild = guildOfChannel(chat, key);
  if (!guild) return { users: [], roles: [] };
  return {
    users: (chat.members[guild.key] ?? []).map((m) => m.user),
    roles: guild.roles.filter((r) => r.id !== guild.id),
  };
}

function displayText(content: string, ctx: MentionContext): string {
  const text = toPlainText(parseMarkdown(content), (n) => {
    if (n.t === "user") return `@${ctx.users.find((u) => u.id === n.id)?.display_name ?? i18n.t("chat.unknownUser")}`;
    if (n.t === "role") return `@${ctx.roles.find((r) => r.id === n.id)?.name ?? "?"}`;
    return "";
  })
    .replace(/\s+/g, " ")
    .trim();
  return text.length > BODY_MAX ? `${text.slice(0, BODY_MAX - 1)}…` : text;
}

/** Shows a notification if the user isn't looking at that channel. */
function show(server: string, message: Message, body: string): void {
  if (doNotDisturb()) return;
  const chat = useChat.getState();
  const key = keyOf(server, message.channel_id);
  if (openChannel() === key && looking()) return;
  const guild = chat.dms[key] ? undefined : guildOfChannel(chat, key);
  const channel = guild?.channels.find((c) => c.key === key);
  const author = message.author.display_name;
  const title = guild ? `${author} (#${channel?.name ?? ""}, ${guild.name})` : author;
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

/**
 * Notifications left to the push (the Android app shows those), by
 * `server|message id` or `call:server|channel id`, in case the server
 * hosting the channel reports that the push didn't go out.
 */
const leftToPush = new Map<string, () => void>();
const LEFT_TO_PUSH_MAX = 100;
/**
 * `PUSH_UNDELIVERED` reports that arrived before the notification was due
 * (an encrypted message still being decrypted), with their arrival time.
 */
const undelivered = new Map<string, number>();
const UNDELIVERED_TTL_MS = 10 * 60_000;

/** Shows now, or with pushes active leaves it to the push (keeping it in case that fails). */
function showOrLeaveToPush(id: string, display: () => void): void {
  if (!pushActive()) return display();
  const reported = undelivered.get(id);
  if (reported !== undefined) {
    undelivered.delete(id);
    if (Date.now() - reported < UNDELIVERED_TTL_MS) return display();
  }
  leftToPush.set(id, display);
  if (leftToPush.size > LEFT_TO_PUSH_MAX) leftToPush.delete(leftToPush.keys().next().value!);
}

/** `PUSH_UNDELIVERED`: the push for a message or call won't come, so notify here. */
export function onPushUndelivered(
  server: string,
  d: { event: "message" | "call"; channel_id: Id; message_id?: Id | null },
): void {
  const id = d.event === "call" ? `call:${keyOf(server, d.channel_id)}` : d.message_id && keyOf(server, d.message_id);
  if (!id) return;
  const display = leftToPush.get(id);
  if (!display) {
    // Not due yet (still decrypting): show it right away once it is.
    undelivered.set(id, Date.now());
    if (undelivered.size > LEFT_TO_PUSH_MAX) undelivered.delete(undelivered.keys().next().value!);
    return;
  }
  leftToPush.delete(id);
  display();
}

/** Tells about an incoming DM call if the user isn't looking. */
export function notifyCall(key: Key, caller: string): void {
  if (!useNotifications.getState().enabled || currentPermission() !== "granted") return;
  // The Android app's push notification rings instead (unless it fails).
  showOrLeaveToPush(`call:${key}`, () => showCall(key, caller));
}

function showCall(key: Key, caller: string): void {
  if (doNotDisturb() || looking()) return;
  try {
    const n = new Notification(caller, { body: i18n.t("voice.callingYou"), tag: `rookla:call:${key}` });
    n.onclick = () => {
      window.focus();
      useChat.getState().select("@me", key);
      n.close?.();
    };
  } catch {
    // See `show`.
  }
}

/** Common checks: notifications on, not mine, author not blocked. */
function mayNotify(server: string, message: Message): boolean {
  if (!useNotifications.getState().enabled || currentPermission() !== "granted") return false;
  const chat = useChat.getState();
  const myId = chat.meByServer[server]?.id;
  if (!myId || message.author.id === myId) return false;
  return !chat.privacy?.blocked.includes(message.author.handle);
}

/**
 * Handles a new plaintext message: notifies per the channel's level
 * (all / mentions / nothing) unless muted. Encrypted messages are
 * handled once decrypted (see `onDecrypted`); if this device can't
 * decrypt, DMs and "all" channels get a generic notification.
 */
export function notifyMessage(server: string, message: Message): void {
  if (message.encrypted?.kind === "commit" || message.encrypted?.edit) return;
  if (!mayNotify(server, message)) return;
  const chat = useChat.getState();
  const key = keyOf(server, message.channel_id);
  if (!(key in chat.dms) && !guildOfChannel(chat, key)) return;
  const prefs = channelPrefs(chat, key);
  if (prefs.muted || prefs.level === "nothing") return;
  if (message.encrypted) {
    if (useE2ee.getState().status === "ready") return;
    if (prefs.level === "all") {
      showOrLeaveToPush(keyOf(server, message.id), () =>
        show(server, message, i18n.t("notifications.encryptedMessage")),
      );
    }
    return;
  }
  const myId = chat.meByServer[server]?.id;
  const myRoles = guildOfChannel(chat, key)?.my_roles;
  if (prefs.level === "mentions" && !mentionsMe(message, myId, myRoles, true)) return;
  if (message.kind === "member_join") {
    const name = message.author.display_name;
    const text = message.content ? welcomeText(message.content, name) : i18n.t("chat.memberJoinText", { name });
    showOrLeaveToPush(keyOf(server, message.id), () => show(server, message, text));
    return;
  }
  // The Android app shows the push notification instead (unless it fails).
  showOrLeaveToPush(keyOf(server, message.id), () => void showWithNames(server, key, message, message.content));
}

/** Shows a notification once the people it mentions are known (large guilds). */
async function showWithNames(server: string, key: Key, message: Message, body: string): Promise<void> {
  const guild = guildOfChannel(useChat.getState(), key);
  if (guild && body.includes("<@")) {
    await ensureMembers(guild.key, mentionedIds(body).users).catch(() => {});
  }
  show(server, message, displayText(body, contextOf(key)) || i18n.t("notifications.attachment"));
}

// ------------------------------------------------- encrypted channels

/** Mentions found by decrypting, per channel key (persisted per profile). */
function loadLocalMentions(): Record<Key, Id[]> {
  try {
    const raw = localStorage.getItem(LOCAL_MENTIONS_KEY);
    const value: unknown = raw ? JSON.parse(raw) : {};
    return value && typeof value === "object" ? (value as Record<Key, Id[]>) : {};
  } catch {
    return {};
  }
}

function saveLocalMentions(value: Record<Key, Id[]>): void {
  try {
    localStorage.setItem(LOCAL_MENTIONS_KEY, JSON.stringify(value));
  } catch {
    // Not persisted: counts are rebuilt only for this session.
  }
}

/** On sign-out: they belong to the account. */
export function clearLocalMentions(): void {
  try {
    localStorage.removeItem(LOCAL_MENTIONS_KEY);
  } catch {
    // Wasn't stored either.
  }
}

/** A deleted message no longer counts, after a restart either. */
export function forgetLocalMention(server: string, channelId: Id, messageId: Id): void {
  const all = loadLocalMentions();
  const key = keyOf(server, channelId);
  const ids = all[key]?.filter((id) => id !== messageId);
  if (!ids || ids.length === all[key]!.length) return;
  if (ids.length) all[key] = ids;
  else delete all[key];
  saveLocalMentions(all);
}

const newer = (a: Id, b: Id | null | undefined) => !b || BigInt(a) > BigInt(b);

/**
 * After `READY` from a server: adds the mentions this device found in
 * encrypted channels (the server's counts can't include them) and forgets
 * those that have been read.
 */
export function applyLocalMentions(server: string): void {
  const all = loadLocalMentions();
  const chat = useChat.getState();
  let changed = false;
  for (const [key, ids] of Object.entries(all)) {
    if (serverOf(key) !== server) continue;
    const read = chat.readStates[key];
    const unread = read ? ids.filter((id) => newer(id, read.lastReadId)) : [];
    if (unread.length !== ids.length) {
      changed = true;
      if (unread.length) all[key] = unread;
      else delete all[key];
    }
    for (const id of unread) chat.addMention(key, id);
  }
  if (changed) saveLocalMentions(all);
}

/** A message this device just decrypted. */
function onDecrypted(channel: { key: Key; server: string }, message: Message, payload: Payload, remote?: boolean): void {
  if (payload.type !== "text") return;
  const chat = useChat.getState();
  const key = channel.key;
  const myId = chat.meByServer[channel.server]?.id;
  if (!myId || message.author.id === myId) return;
  const read = chat.readStates[key];
  if (!newer(message.id, read?.lastReadId)) return;
  const dm = key in chat.dms;
  const guild = dm ? undefined : guildOfChannel(chat, key);
  const ctx = contextOf(key);
  const mentioned = !dm && encryptedMentionsMe(payload.body, myId, guild?.my_roles, ctx.roles);

  if (mentioned) {
    const all = loadLocalMentions();
    const ids = all[key] ?? [];
    if (!ids.includes(message.id)) {
      all[key] = [...ids, message.id].slice(-100);
      saveLocalMentions(all);
      chat.addMention(key, message.id);
    }
  }

  // The tab that decrypted it notifies; other tabs only count mentions.
  if (remote) return;
  if (Date.now() - new Date(message.created_at).getTime() > NOTIFY_MAX_AGE_MS) return;
  if (!mayNotify(channel.server, message)) return;
  const prefs = channelPrefs(chat, key);
  if (prefs.muted || prefs.level === "nothing") return;
  if (prefs.level === "mentions" && !mentioned) return;
  showOrLeaveToPush(keyOf(channel.server, message.id), () =>
    void showWithNames(channel.server, key, message, payload.body),
  );
}

setDecryptListener(onDecrypted);

/** Encrypted channels with unread messages that aren't being decrypted. */
function pendingEncrypted(): ChannelEntry[] {
  const chat = useChat.getState();
  const channels = [...Object.values(chat.dms), ...Object.values(chat.guilds).flatMap((g) => g.channels)];
  return channels.filter((c) => c.encrypted && c.kind !== "voice" && !isLive(c.key) && isUnread(chat.readStates[c.key]));
}

let sweeping: Promise<void> = Promise.resolve();

/**
 * Decrypts unread encrypted channels in the background, one after the
 * other, so their mentions count and new messages notify.
 */
export function decryptUnread(): void {
  sweeping = sweeping.then(async () => {
    if (useE2ee.getState().status !== "ready") return;
    for (const channel of pendingEncrypted()) {
      if (useE2ee.getState().channels[channel.key]?.status === "error") continue;
      await openEncryptedChannel(channel).catch(() => {});
    }
  });
}

/** Called for every gateway message: keeps encrypted channels decrypting. */
export function onEncryptedMessage(server: string, message: Message): void {
  if (message.encrypted?.kind !== "application") return;
  const channel = findChannel(server, message.channel_id);
  if (channel?.encrypted && !isLive(channel.key)) decryptUnread();
}

// -------------------------------------------------------------- reading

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
  return useChat((s) => Object.keys(s.readStates).reduce((sum, key) => sum + unreadView(s, key).mentions, 0));
}

/**
 * Keeps the open channel read while the user looks at it, shows the
 * mention count in the window title and decrypts unread encrypted
 * channels once encryption is ready.
 */
export function useReadTracking(): void {
  const isLooking = useLooking();
  const channelKey = useOpenChannel();
  const unread = useChat((s) => (channelKey ? isUnread(s.readStates[channelKey]) : false));
  const total = useTotalMentions();
  const e2eeReady = useE2ee((s) => s.status === "ready");

  useEffect(() => {
    if (channelKey && unread && isLooking) ackChannel(channelKey);
  }, [channelKey, unread, isLooking]);

  useEffect(() => {
    const base = i18n.t("app.name");
    document.title = total > 0 ? `(${total > 99 ? "99+" : total}) ${base}` : base;
  }, [total]);

  useEffect(() => {
    if (e2eeReady) decryptUnread();
  }, [e2eeReady]);
}
