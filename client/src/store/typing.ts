import { useEffect, useState } from "react";
import { create } from "zustand";

import type { ApiClient } from "../api/client";
import type { User } from "../api/types";
import { keyOf, type Key } from "./chat";

/** How long a typing notice is shown without a new one. */
export const TYPING_SHOW_MS = 10_000;
/** How often the client re-sends "typing" while the user keeps typing. */
export const TYPING_SEND_MS = 8_000;

interface Typist {
  user: User;
  until: number;
}

interface TypingState {
  /** Channel key -> user id -> typist. */
  channels: Record<Key, Record<string, Typist>>;
  started: (server: string, channelId: string, user: User, now?: number) => void;
  stopped: (server: string, channelId: string, userId: string) => void;
}

export const useTyping = create<TypingState>((set) => ({
  channels: {},
  started: (server, channelId, user, now = Date.now()) =>
    set((s) => {
      const key = keyOf(server, channelId);
      return {
        channels: { ...s.channels, [key]: { ...s.channels[key], [user.id]: { user, until: now + TYPING_SHOW_MS } } },
      };
    }),
  stopped: (server, channelId, userId) =>
    set((s) => {
      const key = keyOf(server, channelId);
      if (!s.channels[key]?.[userId]) return s;
      const { [userId]: _gone, ...rest } = s.channels[key];
      void _gone;
      return { channels: { ...s.channels, [key]: rest } };
    }),
}));

/** Users currently typing in a channel, except `myId`. Re-renders as notices expire. */
export function useTypists(channelKey: Key, myId: string | undefined): User[] {
  const typists = useTyping((s) => s.channels[channelKey]);
  const [now, setNow] = useState(() => Date.now());
  const active = Object.values(typists ?? {}).filter((t) => t.until > now && t.user.id !== myId);
  const next = active.length ? Math.min(...active.map((t) => t.until)) : null;
  useEffect(() => {
    if (next === null) return;
    const timer = setTimeout(() => setNow(Date.now()), Math.max(0, next - Date.now()) + 50);
    return () => clearTimeout(timer);
  }, [next, typists]);
  return active.map((t) => t.user);
}

const lastSent = new Map<string, number>();

/** Tells the channel's server that I'm typing, at most every few seconds. */
export function sendTyping(api: ApiClient, channelId: string, now = Date.now()): void {
  const key = keyOf(api.serverName, channelId);
  const last = lastSent.get(key);
  if (last !== undefined && now - last < TYPING_SEND_MS) return;
  lastSent.set(key, now);
  api.typing(channelId).catch(() => {});
}

/** After sending a message the next keystroke may notify again right away. */
export function resetTyping(api: ApiClient, channelId: string): void {
  lastSent.delete(keyOf(api.serverName, channelId));
}
