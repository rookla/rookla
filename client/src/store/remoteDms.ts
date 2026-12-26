// DMs hosted on other servers show up from the home server's list
// (`remoteDms`) until their server answers. This remembers which of them are
// closed, so they don't come back while their server is unreachable, and
// closes the ones closed here meanwhile once it is reachable again. It also
// remembers which other servers have guilds of mine, so an unreachable
// server that only hosts closed DMs isn't worth a notice.

import { create } from "zustand";
import type { ApiClient } from "../api/client";
import type { ServerEvent } from "../api/types";
import { keyOf, serverOf, useChat, type Key } from "./chat";

const STORAGE_KEY = "rookla.closedRemoteDms";
const GUILDS_KEY = "rookla.remoteGuildServers";

/** `closed`: seen closed on its server; `closing`: closed here, not sent yet. */
type ClosedState = "closed" | "closing";

function load(): Record<Key, ClosedState> {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    return raw ? (JSON.parse(raw) as Record<Key, ClosedState>) : {};
  } catch {
    return {};
  }
}

export const useClosedRemoteDms = create<Record<Key, ClosedState>>(() => load());

function loadGuildServers(): string[] {
  try {
    const raw = localStorage.getItem(GUILDS_KEY);
    return raw ? (JSON.parse(raw) as string[]) : [];
  } catch {
    return [];
  }
}

/** Other servers where I had guilds when last connected. */
const useGuildServers = create<string[]>(() => loadGuildServers());

function setHasGuilds(server: string, has: boolean) {
  const current = useGuildServers.getState();
  if (current.includes(server) === has) return;
  const next = has ? [...current, server] : current.filter((s) => s !== server);
  useGuildServers.setState(next, true);
  try {
    if (next.length) localStorage.setItem(GUILDS_KEY, JSON.stringify(next));
    else localStorage.removeItem(GUILDS_KEY);
  } catch {
    // Only lasts until reload then.
  }
}

/**
 * Whether being unable to reach `server` is worth telling: not when all it
 * has of mine are DMs I closed (it is still retried quietly, so they come
 * back when someone writes).
 */
export function unreachableMatters(
  server: string,
  closed = useClosedRemoteDms.getState(),
  guildServers = useGuildServers.getState(),
  remoteDms = useChat.getState().remoteDms,
): boolean {
  if (guildServers.includes(server)) return true;
  const hosted = remoteDms.filter((d) => d.server === server);
  return !hosted.length || hosted.some((d) => !(keyOf(d.server, d.channel_id) in closed));
}

export function useUnreachableMatters(server: string): boolean {
  const closed = useClosedRemoteDms();
  const guildServers = useGuildServers();
  const remoteDms = useChat((s) => s.remoteDms);
  return unreachableMatters(server, closed, guildServers, remoteDms);
}

function update(change: (current: Record<Key, ClosedState>) => Record<Key, ClosedState>) {
  const next = change(useClosedRemoteDms.getState());
  useClosedRemoteDms.setState(next, true);
  try {
    if (Object.keys(next).length) localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
    else localStorage.removeItem(STORAGE_KEY);
  } catch {
    // Storage full or unavailable: it only lasts until reload then.
  }
}

function set(key: Key, state: ClosedState | null) {
  update((current) => {
    if ((current[key] ?? null) === state) return current;
    const { [key]: _old, ...rest } = current;
    void _old;
    return state ? { ...rest, [key]: state } : rest;
  });
}

/** Closes a DM whose server can't be reached; sent when it is reachable again. */
export function closeUnreachableDm(server: string, channelId: string): void {
  set(keyOf(server, channelId), "closing");
}

/** Forgets everything (sign-out). */
export function clearClosedRemoteDms(): void {
  update(() => ({}));
  for (const server of useGuildServers.getState()) setHasGuilds(server, false);
}

/** Follows the DMs of `server` (after the chat store applied `event`). */
export function trackRemoteDms(api: ApiClient, server: string, event: ServerEvent): void {
  const chat = useChat.getState();
  if (server === chat.homeServer) {
    // Drop DMs the home server no longer lists.
    if (event.t === "READY") {
      const listed = new Set(chat.remoteDms.map((d) => keyOf(d.server, d.channel_id)));
      update((current) => Object.fromEntries(Object.entries(current).filter(([key]) => listed.has(key))));
    }
    return;
  }
  if (event.t === "READY") setHasGuilds(server, event.d.guilds.length > 0);
  else if (event.t === "GUILD_CREATE") setHasGuilds(server, true);
  else if (event.t === "GUILD_DELETE") {
    setHasGuilds(server, Object.values(chat.guilds).some((g) => g.server === server));
  }
  if (event.t === "READY") {
    const keys = new Set([
      ...Object.keys(useClosedRemoteDms.getState()).filter((key) => serverOf(key) === server),
      ...chat.remoteDms.filter((d) => d.server === server).map((d) => keyOf(server, d.channel_id)),
    ]);
    for (const key of keys) {
      if (!(key in chat.dms)) {
        set(key, "closed");
      } else if (useClosedRemoteDms.getState()[key] === "closing") {
        const id = chat.dms[key]!.id;
        api.closeDm(id).then(
          () => {
            // A new message may have brought it back already.
            if (useClosedRemoteDms.getState()[key] !== "closing") return;
            set(key, "closed");
            useChat.getState().apply({ t: "CHANNEL_DELETE", d: { id, guild_id: null } }, server);
          },
          // Not closed: show it again rather than pretend.
          () => set(key, null),
        );
      } else {
        set(key, null);
      }
    }
  } else if ((event.t === "CHANNEL_CREATE" || event.t === "CHANNEL_UPDATE") && event.d.kind === "dm") {
    set(keyOf(server, event.d.id), null);
  } else if (event.t === "CHANNEL_DELETE" && !event.d.guild_id) {
    const key = keyOf(server, event.d.id);
    if (chat.remoteDms.some((d) => keyOf(d.server, d.channel_id) === key)) set(key, "closed");
  }
}
