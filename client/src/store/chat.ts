import { create } from "zustand";

import type { Channel, GuildDetail, Id, Member, Message, ServerEvent, User } from "../api/types";

/** Message history of one channel, oldest first. */
export interface ChannelMessages {
  items: Message[];
  /** False once the beginning of the channel has been loaded. */
  hasMore: boolean;
  loading: boolean;
}

/** "@me" selects the direct-message view. */
export type Selection = { guildId: Id | "@me"; channelId: Id | null };

interface ChatState {
  me: User | null;
  guilds: Record<Id, GuildDetail>;
  guildOrder: Id[];
  dms: Record<Id, Channel>;
  members: Record<Id, Member[]>;
  messages: Record<Id, ChannelMessages>;
  selection: Selection;

  reset: () => void;
  apply: (event: ServerEvent) => void;
  select: (guildId: Id | "@me", channelId?: Id | null) => void;
  upsertGuild: (guild: GuildDetail) => void;
  upsertDm: (channel: Channel) => void;
  setMembers: (guildId: Id, members: Member[]) => void;
  upsertMessage: (message: Message) => void;
  prependHistory: (channelId: Id, older: Message[], hasMore: boolean) => void;
  setLoading: (channelId: Id, loading: boolean) => void;
}

const initial = {
  me: null,
  guilds: {},
  guildOrder: [],
  dms: {},
  members: {},
  messages: {},
  selection: { guildId: "@me", channelId: null } as Selection,
};

const byPosition = (a: Channel, b: Channel) =>
  a.position - b.position || (BigInt(a.id) < BigInt(b.id) ? -1 : 1);

const compareIds = (a: Id, b: Id) => (BigInt(a) < BigInt(b) ? -1 : BigInt(a) > BigInt(b) ? 1 : 0);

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

function firstChannel(guild: GuildDetail | undefined): Id | null {
  return guild?.channels.slice().sort(byPosition)[0]?.id ?? null;
}

export const useChat = create<ChatState>((set, get) => ({
  ...initial,

  reset: () => set(initial),

  select: (guildId, channelId) => {
    const target =
      channelId !== undefined
        ? channelId
        : guildId === "@me"
          ? null
          : firstChannel(get().guilds[guildId]);
    set({ selection: { guildId, channelId: target } });
  },

  upsertGuild: (guild) =>
    set((s) => ({
      guilds: { ...s.guilds, [guild.id]: { ...guild, channels: [...guild.channels].sort(byPosition) } },
      guildOrder: s.guildOrder.includes(guild.id) ? s.guildOrder : [...s.guildOrder, guild.id],
    })),

  upsertDm: (channel) => set((s) => ({ dms: { ...s.dms, [channel.id]: channel } })),

  setMembers: (guildId, members) => set((s) => ({ members: { ...s.members, [guildId]: members } })),

  upsertMessage: (message) =>
    set((s) => {
      const current = s.messages[message.channel_id];
      // Ignore live messages for channels never opened; they load on open.
      if (!current) return s;
      return {
        messages: {
          ...s.messages,
          [message.channel_id]: { ...current, items: insertMessage(current.items, message) },
        },
      };
    }),

  prependHistory: (channelId, older, hasMore) =>
    set((s) => {
      const current = s.messages[channelId]?.items ?? [];
      const merged = older.reduce(insertMessage, current);
      return {
        messages: { ...s.messages, [channelId]: { items: merged, hasMore, loading: false } },
      };
    }),

  setLoading: (channelId, loading) =>
    set((s) => ({
      messages: {
        ...s.messages,
        [channelId]: { items: [], hasMore: true, ...s.messages[channelId], loading },
      },
    })),

  apply: (event) => {
    const s = get();
    switch (event.t) {
      case "READY": {
        const guilds: Record<Id, GuildDetail> = {};
        for (const g of event.d.guilds) guilds[g.id] = { ...g, channels: [...g.channels].sort(byPosition) };
        const dms: Record<Id, Channel> = {};
        for (const c of event.d.dm_channels) dms[c.id] = c;
        // Keep the selection if it still exists after a reconnect.
        const sel = s.selection;
        const selectionValid =
          sel.guildId === "@me"
            ? sel.channelId === null || sel.channelId in dms
            : sel.guildId in guilds;
        set({
          me: event.d.user,
          guilds,
          guildOrder: event.d.guilds.map((g) => g.id),
          dms,
          // Drop cached history: events may have been missed while offline.
          messages: {},
          selection: selectionValid ? sel : { guildId: "@me", channelId: null },
        });
        return;
      }
      case "GUILD_CREATE":
        s.upsertGuild(event.d);
        return;
      case "GUILD_UPDATE": {
        const g = s.guilds[event.d.id];
        if (g) s.upsertGuild({ ...g, ...event.d });
        return;
      }
      case "GUILD_DELETE": {
        const { [event.d.id]: _removed, ...rest } = s.guilds;
        void _removed;
        set({
          guilds: rest,
          guildOrder: s.guildOrder.filter((id) => id !== event.d.id),
          selection:
            s.selection.guildId === event.d.id ? { guildId: "@me", channelId: null } : s.selection,
        });
        return;
      }
      case "CHANNEL_CREATE":
      case "CHANNEL_UPDATE": {
        const c = event.d;
        if (c.kind === "dm") {
          s.upsertDm(c);
          return;
        }
        const g = c.guild_id ? s.guilds[c.guild_id] : undefined;
        if (!g) return;
        const channels = [...g.channels.filter((x) => x.id !== c.id), c];
        s.upsertGuild({ ...g, channels });
        return;
      }
      case "CHANNEL_DELETE": {
        const g = event.d.guild_id ? s.guilds[event.d.guild_id] : undefined;
        if (!g) return;
        s.upsertGuild({ ...g, channels: g.channels.filter((c) => c.id !== event.d.id) });
        if (s.selection.channelId === event.d.id) s.select(g.id);
        return;
      }
      case "ROLE_CREATE":
      case "ROLE_UPDATE":
      case "ROLE_DELETE": {
        const g = s.guilds[event.d.guild_id];
        if (!g) return;
        const roles = g.roles.filter((r) => r.id !== event.d.id);
        if (event.t !== "ROLE_DELETE") roles.push(event.d);
        s.upsertGuild({ ...g, roles: roles.sort((a, b) => a.position - b.position) });
        return;
      }
      case "MEMBER_ADD":
      case "MEMBER_UPDATE": {
        const list = s.members[event.d.guild_id];
        if (!list) return;
        const m = event.d.member;
        s.setMembers(event.d.guild_id, [...list.filter((x) => x.user.id !== m.user.id), m]);
        return;
      }
      case "MEMBER_REMOVE": {
        const list = s.members[event.d.guild_id];
        if (list) s.setMembers(event.d.guild_id, list.filter((x) => x.user.id !== event.d.user_id));
        return;
      }
      case "MESSAGE_CREATE":
      case "MESSAGE_UPDATE":
        s.upsertMessage(event.d);
        return;
      case "MESSAGE_DELETE": {
        const current = s.messages[event.d.channel_id];
        if (!current) return;
        set({
          messages: {
            ...s.messages,
            [event.d.channel_id]: {
              ...current,
              items: current.items.filter((m) => m.id !== event.d.id),
            },
          },
        });
        return;
      }
      case "HEARTBEAT_ACK":
        return;
    }
  },
}));
