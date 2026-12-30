// The user's own order of the guild rail. It covers guilds of all servers
// and is kept at the home server, so every device shows the same.

import type { GuildRef } from "../api/types";
import { serverOf, useChat, type Key } from "./chat";
import { useSession } from "./session";

function toRefs(keys: Key[]): GuildRef[] {
  return keys.map((key) => {
    const server = serverOf(key);
    return { server, id: key.slice(server.length + 1) };
  });
}

/** `keys` in the saved order; guilds without a place in it come last. */
export function arrangeGuilds(keys: Key[], saved: Key[] | null): Key[] {
  if (!saved?.length) return keys;
  const known = new Set(keys);
  const placed = saved.filter((k) => known.has(k));
  const has = new Set(placed);
  return [...placed, ...keys.filter((k) => !has.has(k))];
}

/**
 * The new order to save after moving `moved` in front of `before` (`null`:
 * to the end). `shown` is the rail as displayed. Guilds of servers that
 * aren't connected right now keep their place; guilds that no longer exist
 * at a connected server are dropped.
 */
export function moveGuild(shown: Key[], saved: Key[], connected: Set<string>, moved: Key, before: Key | null): Key[] {
  const visible = new Set(shown);
  const kept = saved.filter((k) => visible.has(k) || !connected.has(serverOf(k)));
  const has = new Set(kept);
  const all = [...kept, ...shown.filter((k) => !has.has(k))].filter((k) => k !== moved);
  const at = before === null ? -1 : all.indexOf(before);
  if (at < 0) all.push(moved);
  else all.splice(at, 0, moved);
  return all;
}

/** Moves a guild in the rail: at once here, then at the home server. */
export async function saveGuildMove(shown: Key[], moved: Key, before: Key | null): Promise<void> {
  const api = useSession.getState().api;
  const { savedOrder, meByServer } = useChat.getState();
  if (!api || !savedOrder || moved === before) return;
  const next = moveGuild(shown, savedOrder, new Set(Object.keys(meByServer)), moved, before);
  useChat.setState({ savedOrder: next });
  try {
    await api.saveGuildOrder(toRefs(next));
  } catch (err) {
    // Unless something newer arrived meanwhile.
    if (useChat.getState().savedOrder === next) useChat.setState({ savedOrder });
    throw err;
  }
}
