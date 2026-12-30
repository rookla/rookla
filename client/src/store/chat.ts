import { create } from "zustand";

import type {
  Channel,
  PushKind,
  ChannelCategory,
  GuildDetail,
  Id,
  Member,
  Message,
  NotificationLevel,
  NotificationSetting,
  PrivacySettings,
  ReadState,
  RemoteDm,
  ServerEvent,
  User,
  VoiceState,
} from "../api/types";
import { hasPermission, Permission } from "../api/types";
import { mentionsMe } from "../mentions";
import { sidebarOrder, sortCategories } from "./layout";

/**
 * Ids are only unique per server, so the store keys everything by
 * `server|id`. Entries keep their raw `id` for API calls and carry
 * `server` and `key` for store lookups.
 */
export type Key = string;

export function keyOf(server: string, id: Id): Key {
  return `${server}|${id}`;
}

export function serverOf(key: Key): string {
  return key.slice(0, key.lastIndexOf("|"));
}

export type ChannelEntry = Channel & { server: string; key: Key };
export type GuildEntry = Omit<GuildDetail, "channels" | "categories"> & {
  server: string;
  key: Key;
  channels: ChannelEntry[];
  categories: ChannelCategory[];
};

/** Message history of one channel, oldest first. */
export interface ChannelMessages {
  items: Message[];
  /** False once the beginning of the channel has been loaded. */
  hasMore: boolean;
  loading: boolean;
  /** Ids deleted live, so a late history page doesn't bring them back. */
  deleted?: Id[];
  /** Live edits of messages not loaded yet, for the page being loaded. */
  edits?: Message[];
  /** The last history request failed; opening the channel tries again. */
  failed?: boolean;
  /** Id of the history request in flight (see `setLoading`). */
  request?: number;
}

/** Read position of one channel. */
export interface ChannelRead {
  lastMessageId: Id | null;
  lastReadId: Id | null;
  /** Unread mentions; in DMs every unread message from someone else. */
  mentions: number;
  /** The messages counted, as far as known. */
  mentionIds: Id[];
}

const MENTIONS_MAX = 99;
const nothingRead: ChannelRead = { lastMessageId: null, lastReadId: null, mentions: 0, mentionIds: [] };

/** Counts a message as an unread mention. */
function countMention(read: ChannelRead, id: Id): ChannelRead {
  if (read.mentionIds.includes(id)) return read;
  return {
    ...read,
    mentions: Math.min(MENTIONS_MAX, read.mentions + 1),
    mentionIds: [...read.mentionIds, id].slice(-MENTIONS_MAX),
  };
}

/** Stops counting messages (deleted, read or edited). */
function dropMentions(read: ChannelRead, gone: (id: Id) => boolean): ChannelRead {
  const mentionIds = read.mentionIds.filter((id) => !gone(id));
  if (mentionIds.length === read.mentionIds.length) return read;
  return { ...read, mentions: read.mentions - (read.mentionIds.length - mentionIds.length), mentionIds };
}

/** Whether a channel has messages the user hasn't read. */
export function isUnread(read: ChannelRead | undefined): boolean {
  if (!read?.lastMessageId) return false;
  return !read.lastReadId || BigInt(read.lastMessageId) > BigInt(read.lastReadId);
}

/** Effective notification preferences of one channel. */
export interface ChannelPrefs {
  level: NotificationLevel;
  muted: boolean;
}

/** The guild a channel (by key) belongs to, if any. */
export function guildOfChannel(s: Pick<ChatState, "guilds">, channelKey: Key): GuildEntry | undefined {
  return Object.values(s.guilds).find((g) => g.channels.some((c) => c.key === channelKey));
}

/** Guild-wide preferences (defaults: only mentions, not muted). */
export function guildPrefs(s: Pick<ChatState, "notificationSettings">, guildKey: Key): ChannelPrefs {
  const own = s.notificationSettings[guildKey];
  return { level: own?.level ?? "mentions", muted: !!own?.muted };
}

/**
 * A channel's preferences: its own level, else its guild's; muted if the
 * channel or its guild is. DMs notify about everything by default.
 */
export function channelPrefs(s: Pick<ChatState, "notificationSettings" | "guilds" | "dms">, key: Key): ChannelPrefs {
  const own = s.notificationSettings[key];
  if (key in s.dms) return { level: own?.level ?? "all", muted: !!own?.muted };
  const guild = guildOfChannel(s, key);
  const g = guild ? guildPrefs(s, guild.key) : { level: "mentions" as const, muted: false };
  return { level: own?.level ?? g.level, muted: !!own?.muted || g.muted };
}

/**
 * What the UI shows for a channel: bold unless muted; mention badge unless
 * the level is "nothing".
 */
export function unreadView(
  s: Pick<ChatState, "notificationSettings" | "guilds" | "dms" | "readStates">,
  key: Key,
): { unread: boolean; mentions: number } {
  const read = s.readStates[key];
  if (!isUnread(read)) return { unread: false, mentions: 0 };
  const prefs = channelPrefs(s, key);
  return { unread: !prefs.muted, mentions: prefs.level === "nothing" ? 0 : read!.mentions };
}

/**
 * Replaces every copy of a user's profile that came from `server`
 * (members, message authors, DM recipients, voice states, me).
 */
function withUser(s: ChatState, server: string, update: User): Partial<ChatState> {
  // The server leaves out what isn't set (anymore); merging must clear it.
  const user: User = { avatar: undefined, frame: undefined, nameplate: undefined, ...update };
  const same = (u: User) => u.id === user.id;
  const patch = <T extends { user: User }>(x: T): T => (same(x.user) ? { ...x, user: { ...x.user, ...user } } : x);
  const out: Partial<ChatState> = {};

  const members = { ...s.members };
  let changed = false;
  for (const [key, list] of Object.entries(s.members)) {
    if (serverOf(key) === server && list.some((m) => same(m.user))) {
      members[key] = list.map(patch);
      changed = true;
    }
  }
  if (changed) out.members = members;

  const messages = { ...s.messages };
  changed = false;
  for (const [key, history] of Object.entries(s.messages)) {
    if (serverOf(key) === server && history.items.some((m) => same(m.author))) {
      messages[key] = {
        ...history,
        items: history.items.map((m) => (same(m.author) ? { ...m, author: { ...m.author, ...user } } : m)),
      };
      changed = true;
    }
  }
  if (changed) out.messages = messages;

  const dms = { ...s.dms };
  changed = false;
  for (const [key, dm] of Object.entries(s.dms)) {
    if (dm.server === server && dm.recipients?.some(same)) {
      dms[key] = { ...dm, recipients: dm.recipients.map((r) => (same(r) ? { ...r, ...user } : r)) };
      changed = true;
    }
  }
  if (changed) out.dms = dms;

  const guilds = { ...s.guilds };
  changed = false;
  for (const [key, g] of Object.entries(s.guilds)) {
    if (g.server === server && g.voice_states?.some((v) => same(v.user))) {
      guilds[key] = { ...g, voice_states: g.voice_states.map(patch) };
      changed = true;
    }
  }
  if (changed) out.guilds = guilds;

  // DMs hosted elsewhere are listed by handle.
  if (s.remoteDms.some((d) => d.with === user.handle && d.with_display_name !== user.display_name)) {
    out.remoteDms = s.remoteDms.map((d) => (d.with === user.handle ? { ...d, with_display_name: user.display_name } : d));
  }

  const mine = s.meByServer[server];
  if (mine && same(mine)) {
    out.meByServer = { ...s.meByServer, [server]: user };
    if (server === s.homeServer) out.me = user;
  }
  return out;
}

/** `"@me"` selects the direct-message view. Both fields hold keys. */
export type Selection = { guildId: Key | "@me"; channelId: Key | null };

interface ChatState {
  /** Server of the account the user logged in with. */
  homeServer: string | null;
  /** The user's home account. */
  me: User | null;
  /** The user's record at each connected server (ids differ per server). */
  meByServer: Record<string, User>;
  guilds: Record<Key, GuildEntry>;
  /** Guilds as the servers list them; the rail applies `savedOrder`. */
  guildOrder: Key[];
  /** The user's own order (null: the home server can't store one). */
  savedOrder: Key[] | null;
  dms: Record<Key, ChannelEntry>;
  /** Who is in a DM call, by DM channel key. */
  dmVoice: Record<Key, VoiceState[]>;
  /** Who declined the current call of a DM (cleared when the call ends). */
  callDeclines: Record<Key, Id[]>;
  /** Whether a server has voice configured, by server name. */
  voiceAvailable: Record<string, boolean>;
  /** Push kinds a server offers its own users' devices, by server name. */
  pushKinds: Record<string, PushKind[]>;
  /** DMs hosted on other servers, as announced by the home server. */
  remoteDms: RemoteDm[];
  members: Record<Key, Member[]>;
  messages: Record<Key, ChannelMessages>;
  selection: Selection;
  /** Counts selections that named a channel (the one-pane layout opens it). */
  opened: number;
  /** DM policy and blocked handles (from the home server). */
  privacy: PrivacySettings | null;
  /** Read positions of text channels and DMs. */
  readStates: Record<Key, ChannelRead>;
  /** My notification settings by guild or channel key. */
  notificationSettings: Record<Key, NotificationSetting>;
  /**
   * Connection generation per server, bumped on every READY: history
   * requested before a reconnect is discarded when it arrives after it.
   */
  generations: Record<string, number>;

  reset: () => void;
  setHomeServer: (server: string) => void;
  /** Applies a gateway event from `server` (default: home server). */
  apply: (event: ServerEvent, server?: string) => void;
  /** Selects a guild (or "@me") and optionally a channel, by key. */
  select: (guildKey: Key | "@me", channelKey?: Key | null) => void;
  upsertGuild: (guild: GuildDetail | GuildEntry, server?: string) => void;
  upsertDm: (channel: Channel, server?: string) => void;
  setMembers: (guildKey: Key, members: Member[]) => void;
  upsertMessage: (message: Message, server?: string) => void;
  /**
   * Merges a history page. With `generation` (from `generations` when the
   * request started) a page from before a reconnect is dropped; with
   * `request` (from `setLoading`) one whose entry was dropped and created
   * again meanwhile, e.g. when READ_HISTORY was taken away.
   */
  prependHistory: (channelKey: Key, older: Message[], hasMore: boolean, generation?: number, request?: number) => void;
  /** Marks a channel loading; starting a request returns its id. */
  setLoading: (channelKey: Key, loading: boolean) => number;
  /** A history request failed: marks the entry so opening the channel loads again. */
  historyFailed: (channelKey: Key, generation?: number, request?: number) => void;
  /** Marks a channel read up to `messageId` (never moves back). */
  markRead: (channelKey: Key, messageId: Id) => void;
  /** Counts an unread mention found by the client (encrypted channels). */
  addMention: (channelKey: Key, messageId: Id) => void;
  /** Forgets everything that came from `server`. */
  dropServer: (server: string) => void;
}

const initial = {
  homeServer: null,
  me: null,
  meByServer: {},
  guilds: {},
  guildOrder: [],
  savedOrder: null as Key[] | null,
  dms: {},
  remoteDms: [],
  members: {},
  messages: {},
  selection: { guildId: "@me", channelId: null } as Selection,
  opened: 0,
  privacy: null as PrivacySettings | null,
  /** Who is in a DM call, by DM channel key. */
  dmVoice: {} as Record<Key, VoiceState[]>,
  callDeclines: {} as Record<Key, Id[]>,
  voiceAvailable: {} as Record<string, boolean>,
  pushKinds: {} as Record<string, PushKind[]>,
  readStates: {} as Record<Key, ChannelRead>,
  notificationSettings: {} as Record<Key, NotificationSetting>,
  generations: {} as Record<string, number>,
};

/** Counter for `ChannelMessages.request`. */
let historyRequests = 0;

/** Whether `b` is newer than `a` (anything is newer than nothing). */
const later = (a: Id | null, b: Id) => !a || BigInt(b) > BigInt(a);

function readEntry(r: ReadState): ChannelRead {
  return { lastMessageId: r.last_message_id, lastReadId: r.last_read_id, mentions: r.mention_count, mentionIds: r.mention_ids ?? [] };
}

const byPosition = (a: Channel, b: Channel) =>
  a.position - b.position || (BigInt(a.id) < BigInt(b.id) ? -1 : 1);

const compareIds = (a: Id, b: Id) => (BigInt(a) < BigInt(b) ? -1 : BigInt(a) > BigInt(b) ? 1 : 0);

/** Whether `a` is a later revision of the same message than `b`. */
function newerRevision(a: Message, b: Message): boolean {
  if (!a.edited_at) return false;
  if (!b.edited_at) return true;
  return Date.parse(a.edited_at) > Date.parse(b.edited_at);
}

/**
 * Merges a message from a history page: an older revision than the one
 * already shown (a live edit that overtook the page) is ignored.
 */
function mergeHistoric(items: Message[], message: Message): Message[] {
  const existing = items.find((m) => m.id === message.id);
  if (existing && newerRevision(existing, message)) return items;
  return insertMessage(items, message);
}

/** Inserts or replaces a message, keeping the list sorted by id. */
export function insertMessage(items: Message[], message: Message): Message[] {
  const idx = items.findIndex((m) => m.id === message.id);
  if (idx >= 0) {
    const copy = items.slice();
    copy[idx] = message;
    return copy;
  }
  const last = items[items.length - 1];
  if (!last || compareIds(last.id, message.id) < 0) return [...items, message];
  return [...items, message].sort((a, b) => compareIds(a.id, b.id));
}

export function channelEntry(channel: Channel, server: string): ChannelEntry {
  return { ...channel, server, key: keyOf(server, channel.id) };
}

/** Whether my permissions let me read a guild channel's history. */
export function canReadHistory(
  guild: { my_permissions: string },
  channel: { my_permissions?: string | null },
): boolean {
  return hasPermission(channel.my_permissions ?? guild.my_permissions, Permission.READ_HISTORY);
}

export function guildEntry(guild: GuildDetail | GuildEntry, server: string): GuildEntry {
  return {
    ...guild,
    server,
    key: keyOf(server, guild.id),
    channels: guild.channels.map((c) => channelEntry(c, server)).sort(byPosition),
    categories: sortCategories(guild.categories ?? []),
  };
}

/**
 * Keeps a selection that still exists; a channel that is gone (deleted or
 * hidden) falls back to the guild's first channel, a guild that is gone
 * to the DM view.
 */
function validSelection(
  sel: Selection,
  guilds: Record<Key, GuildEntry>,
  dms: Record<Key, ChannelEntry>,
): Selection {
  if (sel.guildId === "@me") {
    return sel.channelId === null || sel.channelId in dms ? sel : { guildId: "@me", channelId: null };
  }
  const guild = guilds[sel.guildId];
  if (!guild) return { guildId: "@me", channelId: null };
  if (sel.channelId !== null && guild.channels.some((c) => c.key === sel.channelId)) return sel;
  return { guildId: sel.guildId, channelId: firstChannel(guild) };
}

/** Drops the given keys from a record (the same record if none is there). */
function omitKeys<T>(record: Record<Key, T>, keys: Key[]): Record<Key, T> {
  if (!keys.some((k) => k in record)) return record;
  const out = { ...record };
  for (const k of keys) delete out[k];
  return out;
}

/** The channel to open with a guild: the first text channel in the sidebar. */
function firstChannel(guild: GuildEntry | undefined): Key | null {
  if (!guild) return null;
  const order = sidebarOrder(guild);
  return (order.find((c) => c.kind !== "voice") ?? order[0])?.key ?? null;
}

function groupBy<T>(items: T[], key: (item: T) => Key): Record<Key, T[]> {
  const out: Record<Key, T[]> = {};
  for (const item of items) (out[key(item)] ??= []).push(item);
  return out;
}

/** Drops all keys belonging to `server` from a record. */
function without<T>(record: Record<Key, T>, server: string): Record<Key, T> {
  return Object.fromEntries(Object.entries(record).filter(([k]) => serverOf(k) !== server));
}

/** The server that hosts what is currently selected. */
export function selectedServer(s: Pick<ChatState, "selection" | "homeServer">): string | null {
  const { guildId, channelId } = s.selection;
  if (guildId !== "@me") return serverOf(guildId);
  if (channelId) return serverOf(channelId);
  return s.homeServer;
}

export const useChat = create<ChatState>((set, get) => {
  const home = (server?: string) => server ?? get().homeServer ?? "";

  return {
    ...initial,

    reset: () => set(initial),

    setHomeServer: (server) => set({ homeServer: server }),

    select: (guildKey, channelKey) => {
      const target =
        channelKey !== undefined
          ? channelKey
          : guildKey === "@me"
            ? null
            : firstChannel(get().guilds[guildKey]);
      set((s) => ({
        selection: { guildId: guildKey, channelId: target },
        opened: channelKey ? s.opened + 1 : s.opened,
      }));
    },

    upsertGuild: (guild, server) =>
      set((s) => {
        const entry = guildEntry(guild, server ?? ("server" in guild ? guild.server : home()));
        const guilds = { ...s.guilds, [entry.key]: entry };
        // Channels that disappeared (deleted or no longer visible) take their
        // cached history and unread mentions with them; a later grant loads
        // them fresh.
        const previous = s.guilds[entry.key];
        const kept = new Set(entry.channels.map((c) => c.key));
        const removed = (previous?.channels ?? []).map((c) => c.key).filter((k) => !kept.has(k));
        // Where READ_HISTORY changed, the loaded messages go: without it what
        // was loaded before stops showing (new messages still arrive), with
        // it again the history loads anew.
        const historyChanged = previous
          ? entry.channels
              .filter((c) => {
                const old = previous.channels.find((o) => o.key === c.key);
                return old && canReadHistory(previous, old) !== canReadHistory(entry, c);
              })
              .map((c) => c.key)
          : [];
        return {
          guilds,
          guildOrder: s.guildOrder.includes(entry.key) ? s.guildOrder : [...s.guildOrder, entry.key],
          ...(removed.length || historyChanged.length
            ? { messages: omitKeys(s.messages, [...removed, ...historyChanged]) }
            : {}),
          ...(removed.length
            ? {
                readStates: omitKeys(s.readStates, removed),
                selection: validSelection(s.selection, guilds, s.dms),
              }
            : {}),
        };
      }),

    upsertDm: (channel, server) =>
      set((s) => {
        const entry = channelEntry(channel, home(server));
        return { dms: { ...s.dms, [entry.key]: entry } };
      }),

    setMembers: (guildKey, members) => set((s) => ({ members: { ...s.members, [guildKey]: members } })),

    upsertMessage: (message, server) =>
      set((s) => {
        const key = keyOf(home(server), message.channel_id);
        const current = s.messages[key];
        // Ignore live messages for channels never opened; they load on open.
        // An answer that arrives late must not bring back a deleted message.
        if (!current || current.deleted?.includes(message.id)) return s;
        return {
          messages: { ...s.messages, [key]: { ...current, items: insertMessage(current.items, message) } },
        };
      }),

    prependHistory: (channelKey, older, hasMore, generation, request) =>
      set((s) => {
        if (generation !== undefined && (s.generations[serverOf(channelKey)] ?? 0) !== generation) return s;
        const entry = s.messages[channelKey];
        // The entry is created when loading starts; gone (or created anew)
        // means the channel was removed, hidden or lost READ_HISTORY meanwhile.
        if (!entry || (request !== undefined && entry.request !== request)) return s;
        const deleted = new Set(entry.deleted ?? []);
        const edits = new Map((entry.edits ?? []).map((m) => [m.id, m]));
        const current = (m: Message) => {
          const edit = edits.get(m.id);
          return edit && newerRevision(edit, m) ? edit : m;
        };
        const merged = older.filter((m) => !deleted.has(m.id)).map(current).reduce(mergeHistoric, entry.items);
        return {
          messages: {
            ...s.messages,
            [channelKey]: { ...entry, items: merged, hasMore, loading: false, failed: false, edits: undefined },
          },
        };
      }),

    historyFailed: (channelKey, generation, request) =>
      set((s) => {
        if (generation !== undefined && (s.generations[serverOf(channelKey)] ?? 0) !== generation) return s;
        const entry = s.messages[channelKey];
        if (!entry || (request !== undefined && entry.request !== request)) return s;
        return { messages: { ...s.messages, [channelKey]: { ...entry, loading: false, failed: true } } };
      }),

    setLoading: (channelKey, loading) => {
      const request = loading ? ++historyRequests : 0;
      set((s) => ({
        messages: {
          ...s.messages,
          [channelKey]: {
            items: [],
            hasMore: true,
            ...s.messages[channelKey],
            loading,
            ...(loading ? { request } : {}),
          },
        },
      }));
      return request;
    },

    markRead: (channelKey, messageId) =>
      set((s) => {
        const current = s.readStates[channelKey] ?? nothingRead;
        if (!later(current.lastReadId, messageId)) return s;
        // Older servers only tell the number: those go once caught up.
        const { mentions, mentionIds } = dropMentions(current, (id) => !later(messageId, id));
        const left = { mentions, mentionIds };
        const caughtUp = !current.lastMessageId || !later(messageId, current.lastMessageId);
        return {
          readStates: {
            ...s.readStates,
            [channelKey]: {
              lastMessageId: later(current.lastMessageId, messageId) ? messageId : current.lastMessageId,
              lastReadId: messageId,
              ...(caughtUp ? { mentions: 0, mentionIds: [] } : left),
            },
          },
        };
      }),

    addMention: (channelKey, messageId) =>
      set((s) => {
        const current = s.readStates[channelKey];
        if (!current || !later(current.lastReadId, messageId)) return s;
        return {
          readStates: {
            ...s.readStates,
            [channelKey]: {
              ...countMention(current, messageId),
              lastMessageId: later(current.lastMessageId, messageId) ? messageId : current.lastMessageId,
            },
          },
        };
      }),

    dropServer: (server) =>
      set((s) => {
        const { [server]: _gone, ...meByServer } = s.meByServer;
        void _gone;
        const selection =
          selectedServer(s) === server && server !== s.homeServer
            ? ({ guildId: "@me", channelId: null } as Selection)
            : s.selection;
        return {
          meByServer,
          guilds: without(s.guilds, server),
          guildOrder: s.guildOrder.filter((k) => serverOf(k) !== server),
          dms: without(s.dms, server),
          dmVoice: without(s.dmVoice, server),
          callDeclines: without(s.callDeclines, server),
          members: without(s.members, server),
          messages: without(s.messages, server),
          readStates: without(s.readStates, server),
          notificationSettings: without(s.notificationSettings, server),
          generations: { ...s.generations, [server]: (s.generations[server] ?? 0) + 1 },
          selection,
        };
      }),

    apply: (event, serverArg) => {
      const server = home(serverArg);
      const s = get();
      const gk = (id: Id) => keyOf(server, id);
      switch (event.t) {
        case "READY": {
          const guilds = { ...without(s.guilds, server) };
          for (const g of event.d.guilds) {
            const entry = guildEntry(g, server);
            guilds[entry.key] = entry;
          }
          const dms = { ...without(s.dms, server) };
          for (const c of event.d.dm_channels) {
            const entry = channelEntry(c, server);
            dms[entry.key] = entry;
          }
          const isHome = server === s.homeServer;
          set({
            ...(isHome
              ? { me: event.d.user, remoteDms: event.d.remote_dms ?? [], privacy: event.d.privacy ?? null, savedOrder: event.d.guild_order?.map((g) => keyOf(g.server, g.id)) ?? null }
              : {}),
            meByServer: { ...s.meByServer, [server]: event.d.user },
            guilds,
            guildOrder: [
              ...s.guildOrder.filter((k) => serverOf(k) !== server),
              ...event.d.guilds.map((g) => gk(g.id)),
            ],
            dms,
            dmVoice: {
              ...without(s.dmVoice, server),
              ...groupBy(event.d.dm_voice_states ?? [], (v) => gk(v.channel_id)),
            },
            callDeclines: without(s.callDeclines, server),
            voiceAvailable: { ...s.voiceAvailable, [server]: !!event.d.voice_available },
            pushKinds: { ...s.pushKinds, [server]: event.d.push_kinds ?? [] },
            readStates: {
              ...without(s.readStates, server),
              ...Object.fromEntries((event.d.read_states ?? []).map((r) => [gk(r.channel_id), readEntry(r)])),
            },
            notificationSettings: {
              ...without(s.notificationSettings, server),
              ...Object.fromEntries((event.d.notification_settings ?? []).map((n) => [gk(n.target_id), n])),
            },
            // Drop cached history: events may have been missed while offline.
            messages: without(s.messages, server),
            generations: { ...s.generations, [server]: (s.generations[server] ?? 0) + 1 },
            // Keep the selection if it still exists after a reconnect.
            selection: validSelection(s.selection, guilds, dms),
          });
          return;
        }
        case "REMOTE_DM_CREATE": {
          const same = (d: RemoteDm) => d.server === event.d.server && d.channel_id === event.d.channel_id;
          // Sent again when the other person's name changed.
          const remoteDms = s.remoteDms.some(same)
            ? s.remoteDms.map((d) => (same(d) ? event.d : d))
            : [event.d, ...s.remoteDms];
          set({ remoteDms });
          return;
        }
        case "GUILD_CREATE":
          s.upsertGuild(event.d, server);
          return;
        case "GUILD_UPDATE": {
          const g = s.guilds[gk(event.d.id)];
          // Cleared fields may arrive as null or be left out.
          if (g)
            s.upsertGuild(
              {
                ...g,
                ...event.d,
                icon: event.d.icon ?? null,
                public: event.d.public ?? false,
                system_channel_id: event.d.system_channel_id ?? null,
                description: event.d.description ?? null,
                welcome_message: event.d.welcome_message ?? null,
              },
              server,
            );
          return;
        }
        case "CATEGORIES_UPDATE": {
          const g = s.guilds[gk(event.d.guild_id)];
          if (g) s.upsertGuild({ ...g, categories: event.d.categories }, server);
          return;
        }
        case "GUILD_DELETE": {
          const key = gk(event.d.id);
          const { [key]: removed, ...rest } = s.guilds;
          const channels = (removed?.channels ?? []).map((c) => c.key);
          set({
            guilds: rest,
            guildOrder: s.guildOrder.filter((k) => k !== key),
            members: omitKeys(s.members, [key]),
            messages: omitKeys(s.messages, channels),
            readStates: omitKeys(s.readStates, channels),
            selection: s.selection.guildId === key ? { guildId: "@me", channelId: null } : s.selection,
          });
          return;
        }
        case "CHANNEL_CREATE":
        case "CHANNEL_UPDATE": {
          const c = event.d;
          if (c.kind === "dm") {
            s.upsertDm(c, server);
            return;
          }
          const g = c.guild_id ? s.guilds[gk(c.guild_id)] : undefined;
          if (!g) return;
          const channels = [...g.channels.filter((x) => x.id !== c.id), channelEntry(c, server)];
          s.upsertGuild({ ...g, channels }, server);
          return;
        }
        case "CHANNEL_DELETE": {
          if (!event.d.guild_id) {
            // A DM I closed (here or on another device). Its history is
            // loaded afresh when it comes back.
            const key = gk(event.d.id);
            if (!(key in s.dms)) return;
            const dms = omitKeys(s.dms, [key]);
            set({
              dms,
              messages: omitKeys(s.messages, [key]),
              selection: validSelection(s.selection, s.guilds, dms),
            });
            return;
          }
          const g = s.guilds[gk(event.d.guild_id)];
          if (!g) return;
          // upsertGuild drops its history and moves the selection away.
          s.upsertGuild({ ...g, channels: g.channels.filter((c) => c.id !== event.d.id) }, server);
          return;
        }
        case "ROLE_CREATE":
        case "ROLE_UPDATE":
        case "ROLE_DELETE": {
          const g = s.guilds[gk(event.d.guild_id)];
          if (!g) return;
          let roles = g.roles.filter((r) => r.id !== event.d.id);
          // A new role goes to the bottom and moves the others up.
          if (event.t === "ROLE_CREATE" && roles.length === g.roles.length) {
            roles = roles.map((r) => (r.position >= event.d.position ? { ...r, position: r.position + 1 } : r));
          }
          if (event.t !== "ROLE_DELETE") roles.push(event.d);
          s.upsertGuild({ ...g, roles: roles.sort((a, b) => a.position - b.position) }, server);
          return;
        }
        case "MEMBER_ADD":
        case "MEMBER_UPDATE": {
          const key = gk(event.d.guild_id);
          const g = s.guilds[key];
          const list = s.members[key];
          // Our own join follows GUILD_CREATE, whose count already includes us;
          // a member already listed isn't new either.
          const counted =
            event.d.member.user.id === s.meByServer[server]?.id ||
            !!list?.some((x) => x.user.id === event.d.member.user.id);
          if (event.t === "MEMBER_ADD" && g && g.member_count !== undefined && !counted) {
            s.upsertGuild({ ...g, member_count: g.member_count + 1 }, server);
          }
          if (!list) return;
          const m = event.d.member;
          s.setMembers(key, [...list.filter((x) => x.user.id !== m.user.id), m]);
          return;
        }
        case "MEMBER_REMOVE": {
          const key = gk(event.d.guild_id);
          const g = s.guilds[key];
          if (g && g.member_count !== undefined) {
            s.upsertGuild({ ...g, member_count: Math.max(0, g.member_count - 1) }, server);
          }
          const list = s.members[key];
          if (list) s.setMembers(key, list.filter((x) => x.user.id !== event.d.user_id));
          return;
        }
        case "MESSAGE_CREATE": {
          const m = event.d;
          // Commits and encrypted edits don't make a channel unread.
          if (m.encrypted?.kind !== "commit" && !m.encrypted?.edit) {
            const key = gk(m.channel_id);
            const myId = s.meByServer[server]?.id;
            if (m.author.id === myId) {
              // Writing in a channel means having read it.
              s.markRead(key, m.id);
            } else {
              const current = get().readStates[key] ?? nothingRead;
              if (later(current.lastMessageId, m.id) && later(current.lastReadId, m.id)) {
                const counts =
                  key in s.dms || (!m.encrypted && mentionsMe(m, myId, guildOfChannel(s, key)?.my_roles, true));
                set((st) => ({
                  readStates: {
                    ...st.readStates,
                    [key]: {
                      ...(counts ? countMention(current, m.id) : current),
                      lastMessageId: m.id,
                    },
                  },
                }));
              }
            }
          }
          get().upsertMessage(m, server);
          return;
        }
        case "MESSAGE_UPDATE": {
          const m = event.d;
          const key = gk(m.channel_id);
          const read = s.readStates[key];
          if (read && !(key in s.dms) && !m.encrypted && m.author.id !== s.meByServer[server]?.id) {
            const counted = read.mentionIds.includes(m.id);
            // `@here` counts only if it reached me when it was sent.
            const counts =
              later(read.lastReadId, m.id) &&
              mentionsMe(m, s.meByServer[server]?.id, guildOfChannel(s, key)?.my_roles, counted);
            if (counts !== counted) {
              const next = counts ? countMention(read, m.id) : dropMentions(read, (id) => id === m.id);
              set((st) => ({ readStates: { ...st.readStates, [key]: next } }));
            }
          }
          const current = s.messages[key];
          if (!current) return;
          if (current.items.some((x) => x.id === m.id)) return s.upsertMessage(m, server);
          // Not loaded: showing it would leave a gap before it.
          if (!current.loading) return;
          const edits = [...(current.edits ?? []).filter((x) => x.id !== m.id), m].slice(-200);
          set((st) => ({ messages: { ...st.messages, [key]: { ...current, edits } } }));
          return;
        }
        case "ATTACHMENT_DELETE": {
          const current = s.messages[gk(event.d.channel_id)];
          const message = current?.items.find((m) => m.id === event.d.message_id);
          if (!message) return;
          const attachments = (message.attachments ?? []).map((a) =>
            a.id === event.d.id ? { ...a, expired: true, thumbnail: false } : a,
          );
          s.upsertMessage({ ...message, attachments }, server);
          return;
        }
        case "MESSAGE_ACK":
          s.markRead(gk(event.d.channel_id), event.d.message_id);
          return;
        case "NOTIFICATION_SETTING_UPDATE": {
          const key = gk(event.d.target_id);
          const { [key]: _old, ...rest } = s.notificationSettings;
          void _old;
          const isDefault = event.d.level === null && !event.d.muted;
          set({ notificationSettings: isDefault ? rest : { ...rest, [key]: event.d } });
          return;
        }
        case "MESSAGE_DELETE": {
          const key = gk(event.d.channel_id);
          const read = s.readStates[key];
          if (read?.mentionIds.includes(event.d.id)) {
            const next = dropMentions(read, (id) => id === event.d.id);
            set((st) => ({ readStates: { ...st.readStates, [key]: next } }));
          }
          const current = s.messages[key];
          if (!current) return;
          set({
            messages: {
              ...s.messages,
              [key]: {
                ...current,
                items: current.items.filter((m) => m.id !== event.d.id),
                deleted: [...(current.deleted ?? []), event.d.id].slice(-200),
              },
            },
          });
          return;
        }
        case "VOICE_STATE_UPDATE":
        case "VOICE_STATE_REMOVE": {
          const userId = event.t === "VOICE_STATE_UPDATE" ? event.d.user.id : event.d.user_id;
          if (event.d.guild_id === null) {
            const key = gk(event.d.channel_id);
            const states = (s.dmVoice[key] ?? []).filter((v) => v.user.id !== userId);
            if (event.t === "VOICE_STATE_UPDATE") states.push(event.d);
            const { [key]: _declines, ...rest } = s.callDeclines;
            void _declines;
            // A call ends when nobody is left; the next one rings again.
            set({ dmVoice: { ...s.dmVoice, [key]: states }, ...(states.length ? {} : { callDeclines: rest }) });
            return;
          }
          const g = s.guilds[gk(event.d.guild_id)];
          if (!g) return;
          const states = (g.voice_states ?? []).filter(
            (v) => !(v.channel_id === event.d.channel_id && v.user.id === userId),
          );
          if (event.t === "VOICE_STATE_UPDATE") states.push(event.d);
          s.upsertGuild({ ...g, voice_states: states }, server);
          return;
        }
        case "CALL_DECLINE": {
          const key = gk(event.d.channel_id);
          if (!s.dmVoice[key]?.length) return;
          const ids = s.callDeclines[key] ?? [];
          if (!ids.includes(event.d.user_id)) {
            set({ callDeclines: { ...s.callDeclines, [key]: [...ids, event.d.user_id] } });
          }
          return;
        }
        case "PRIVACY_UPDATE":
          if (server === s.homeServer) set({ privacy: event.d });
          return;
        case "GUILD_ORDER_UPDATE":
          if (server === s.homeServer) set({ savedOrder: event.d.guilds.map((g) => keyOf(g.server, g.id)) });
          return;
        case "USER_UPDATE":
          set(withUser(s, server, event.d));
          return;
        case "HEARTBEAT_ACK":
          return;
      }
    },
  };
});
