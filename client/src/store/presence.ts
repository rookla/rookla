import { create } from "zustand";

import type { GuildDetail, Presence, PresenceStatus } from "../api/types";
import { keyOf, type Key } from "./chat";

/** What the user picks; `idle` is also set automatically after a while. */
export type MyStatus = "online" | "idle" | "dnd" | "invisible";

export const MY_STATUSES: MyStatus[] = ["online", "idle", "dnd", "invisible"];
const PREF_KEY = "rookla.presence";
/** Without keyboard or pointer input for this long, "online" turns "idle". */
export const IDLE_AFTER_MS = 10 * 60 * 1000;

function loadPref(): MyStatus {
  try {
    const value = localStorage.getItem(PREF_KEY);
    return MY_STATUSES.includes(value as MyStatus) ? (value as MyStatus) : "online";
  } catch {
    return "online";
  }
}

/** The status sent to servers: the choice, or idle while away. */
export function effectiveStatus(pref: MyStatus, away: boolean): MyStatus {
  return pref === "online" && away ? "idle" : pref;
}

interface PresenceState {
  /** Visible status per user key (`server|userId`); missing = offline. */
  statuses: Record<Key, PresenceStatus>;
  pref: MyStatus;
  away: boolean;
  /** A server sent its snapshot: replace what we knew about its users. */
  ready: (server: string, guilds: GuildDetail[], presences: Presence[]) => void;
  guild: (server: string, guild: GuildDetail) => void;
  update: (server: string, presence: Presence) => void;
  setPref: (pref: MyStatus) => void;
  setAway: (away: boolean) => void;
}

function withStatus(statuses: Record<Key, PresenceStatus>, server: string, p: Presence) {
  const key = keyOf(server, p.user_id);
  if (p.status === "offline" || p.status === "invisible") {
    if (!(key in statuses)) return statuses;
    const { [key]: _gone, ...rest } = statuses;
    void _gone;
    return rest;
  }
  return statuses[key] === p.status ? statuses : { ...statuses, [key]: p.status };
}

/** Sends the current status to every connected server. */
let broadcast: (status: MyStatus) => void = () => {};

export function setPresenceBroadcast(fn: (status: MyStatus) => void) {
  broadcast = fn;
}

export const usePresence = create<PresenceState>((set, get) => ({
  statuses: {},
  pref: loadPref(),
  away: false,
  ready: (server, guilds, presences) =>
    set((s) => {
      const prefix = `${server}|`;
      let statuses = Object.fromEntries(Object.entries(s.statuses).filter(([k]) => !k.startsWith(prefix)));
      for (const p of [...guilds.flatMap((g) => g.presences ?? []), ...presences]) {
        statuses = withStatus(statuses, server, p);
      }
      return { statuses };
    }),
  guild: (server, guild) =>
    set((s) => ({ statuses: (guild.presences ?? []).reduce((acc, p) => withStatus(acc, server, p), s.statuses) })),
  update: (server, presence) => set((s) => ({ statuses: withStatus(s.statuses, server, presence) })),
  setPref: (pref) => {
    try {
      localStorage.setItem(PREF_KEY, pref);
    } catch {
      // Not persisted; still applies to this session.
    }
    const before = effectiveStatus(get().pref, get().away);
    set({ pref });
    const after = effectiveStatus(pref, get().away);
    if (before !== after) broadcast(after);
  },
  setAway: (away) => {
    const before = effectiveStatus(get().pref, get().away);
    set({ away });
    const after = effectiveStatus(get().pref, away);
    if (before !== after) broadcast(after);
  },
}));

/** The status to announce when (re)connecting. */
export function currentStatus(): MyStatus {
  const { pref, away } = usePresence.getState();
  return effectiveStatus(pref, away);
}

/** Visible status of a user at a server. */
export function usePresenceOf(server: string | undefined, userId: string | undefined): PresenceStatus {
  return usePresence((s) => (server && userId ? (s.statuses[keyOf(server, userId)] ?? "offline") : "offline"));
}

/** Do not disturb: no notifications. */
export function doNotDisturb(): boolean {
  return usePresence.getState().pref === "dnd";
}

let watching = false;

/** Marks the user away after a while without input, across tabs. */
export function watchActivity(): void {
  if (watching || typeof window === "undefined") return;
  watching = true;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let last = 0;
  const active = () => {
    const away = usePresence.getState().away;
    // Pointer moves come in bursts; resetting the timer every few seconds is enough.
    if (!away && Date.now() - last < 5000) return;
    last = Date.now();
    if (away) usePresence.getState().setAway(false);
    if (timer) clearTimeout(timer);
    timer = setTimeout(() => usePresence.getState().setAway(true), IDLE_AFTER_MS);
  };
  // Pref changes in another tab apply here too.
  window.addEventListener("storage", (e) => {
    if (e.key === PREF_KEY) usePresence.getState().setPref(loadPref());
  });
  for (const type of ["pointerdown", "pointermove", "keydown", "wheel", "focus"]) {
    window.addEventListener(type, active, { passive: true });
  }
  active();
}
