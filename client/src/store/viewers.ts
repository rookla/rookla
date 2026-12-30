// Which members can see a channel, for the member list. Only the server
// knows: clients don't get the permission overwrites unless they may edit
// them. Reloaded shortly after anything that can change the answer.

import { useEffect } from "react";
import { create } from "zustand";

import type { ChannelViewers, Id, ServerEvent } from "../api/types";
import { keyOf, serverOf, type Key } from "./chat";
import { useSession } from "./session";

interface ViewersState {
  /** By channel key. Missing: not loaded, or the server can't tell. */
  viewers: Record<Key, ChannelViewers>;
  /** Bumped by guild key when the lists of its channels may be outdated. */
  versions: Record<Key, number>;
}

export const useViewers = create<ViewersState>(() => ({ viewers: {}, versions: {} }));

/**
 * Wait before reloading: collects bursts, and spreads the requests of
 * everyone looking at the same guild.
 */
const RELOAD_MIN_MS = 500;
const RELOAD_SPREAD_MS = 2000;

/** Whether nobody can be kept from seeing the channel, whoever joins. */
export const isOpen = (v: ChannelViewers): boolean => !v.only && !v.except;

/** A test for who sees the channel. */
export function viewerTest(v: ChannelViewers | undefined): (user: Id) => boolean {
  if (v?.only) {
    const only = new Set(v.only);
    return (id) => only.has(id);
  }
  if (v?.except) {
    const except = new Set(v.except);
    return (id) => !except.has(id);
  }
  return () => true;
}

function bump(match: (guildKey: Key) => boolean) {
  useViewers.setState((s) => ({
    versions: Object.fromEntries(Object.entries(s.versions).map(([k, v]) => [k, match(k) ? v + 1 : v])),
  }));
}

/** Every gateway event passes here. */
export function recordViewerEvent(server: string, event: ServerEvent): void {
  switch (event.t) {
    case "READY":
      return bump((k) => serverOf(k) === server);
    case "GUILD_UPDATE":
      return bump((k) => k === keyOf(server, event.d.id));
    case "CHANNEL_UPDATE":
    case "CATEGORIES_UPDATE":
    case "ROLE_UPDATE":
    case "ROLE_DELETE":
    case "MEMBER_ADD":
    case "MEMBER_UPDATE":
    case "MEMBER_REMOVE": {
      const guild = event.d.guild_id;
      if (guild) bump((k) => k === keyOf(server, guild));
    }
  }
}

/** Forgets a server's channels (sign-out, server dropped). */
export function forgetViewers(server: string): void {
  const rest = <V>(map: Record<Key, V>) =>
    Object.fromEntries(Object.entries(map).filter(([k]) => serverOf(k) !== server));
  useViewers.setState((s) => ({ viewers: rest(s.viewers), versions: rest(s.versions) }));
}

/** Who sees the channel; `undefined` until known. Kept current while mounted. */
export function useChannelViewers(guildKey: Key, channelKey: Key | null): ChannelViewers | undefined {
  const viewers = useViewers((s) => (channelKey ? s.viewers[channelKey] : undefined));
  const version = useViewers((s) => s.versions[guildKey]);
  const api = useSession((s) => s.clients[serverOf(guildKey)]);

  // Registers the guild, so events start counting.
  useEffect(() => {
    if (useViewers.getState().versions[guildKey] === undefined) {
      useViewers.setState((s) => ({ versions: { ...s.versions, [guildKey]: 0 } }));
    }
  }, [guildKey, version]);

  useEffect(() => {
    if (!api || !channelKey) return;
    let cancelled = false;
    const load = () =>
      api
        .channelViewers(channelKey.slice(serverOf(channelKey).length + 1))
        .then((v) => {
          if (!cancelled) useViewers.setState((s) => ({ viewers: { ...s.viewers, [channelKey]: v } }));
        })
        // Older servers don't have this: everyone stays listed.
        .catch(() => {});
    const known = !!useViewers.getState().viewers[channelKey];
    const timer = setTimeout(() => void load(), known ? RELOAD_MIN_MS + Math.random() * RELOAD_SPREAD_MS : 0);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [api, channelKey, version]);

  return viewers;
}
