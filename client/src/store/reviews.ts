// What waits for my decision on each connected server: reports in guilds I
// moderate, escalated reports (operators) and decorations to review. Shown
// as badges on the way to where it is handled.

import { create } from "zustand";

import type { ApiClient } from "../api/client";
import { openReviews, type OpenReviews } from "../api/moderation";
import { hasPermission, Permission, type ServerEvent } from "../api/types";
import { keyOf, serverOf, useChat, type Key } from "./chat";

interface ReviewCounts {
  /** Open reports I may handle, per guild. */
  guilds: Record<Key, number>;
  /** Escalated reports, per server I operate. */
  reports: Record<string, number>;
  /** Decorations to review, per server. */
  decorations: Record<string, number>;
}

const NONE: ReviewCounts = { guilds: {}, reports: {}, decorations: {} };

export const useReviews = create<ReviewCounts>(() => NONE);

/** Several changes at once (e.g. someone clearing the queue) ask only once. */
export const REVIEWS_DELAY_MS = 300;

const timers = new Map<string, ReturnType<typeof setTimeout>>();
/** Newest request per server: a slower, older answer is ignored. */
const requests = new Map<string, number>();
let lastRequest = 0;

function without(counts: ReviewCounts, server: string): ReviewCounts {
  const { [server]: _r, ...reports } = counts.reports;
  const { [server]: _d, ...decorations } = counts.decorations;
  void _r;
  void _d;
  const guilds = Object.fromEntries(Object.entries(counts.guilds).filter(([key]) => serverOf(key) !== server));
  return { guilds, reports, decorations };
}

function store(server: string, open: OpenReviews): void {
  useReviews.setState((s) => {
    const rest = without(s, server);
    return {
      guilds: { ...rest.guilds, ...Object.fromEntries(open.guilds.map((g) => [keyOf(server, g.guild_id), g.reports])) },
      reports: { ...rest.reports, [server]: open.reports },
      decorations: { ...rest.decorations, [server]: open.decorations },
    };
  });
}

/** Asks `api`'s server again, shortly. */
export function refreshReviews(api: ApiClient): void {
  const server = api.serverName;
  if (timers.has(server)) return;
  const timer = setTimeout(() => {
    timers.delete(server);
    const request = ++lastRequest;
    requests.set(server, request);
    openReviews(api).then(
      (open) => {
        if (requests.get(server) === request) store(server, open);
      },
      // Offline or an older server without this: the numbers stay as they
      // are, and the next READY or change asks again.
      () => {},
    );
  }, REVIEWS_DELAY_MS);
  timers.set(server, timer);
}

/** My permissions in a guild changed: they decide which reports I handle. */
export function refreshGuildReviews(api: ApiClient, key: Key): void {
  const guild = useChat.getState().guilds[key];
  const moderator = !!guild && hasPermission(guild.my_permissions, Permission.MANAGE_MESSAGES);
  if (moderator || useReviews.getState().guilds[key]) refreshReviews(api);
}

export function recordReviewEvent(api: ApiClient, server: string, event: ServerEvent): void {
  if (event.t === "READY" || event.t === "REVIEWS_UPDATE") refreshReviews(api);
  else if (event.t === "GUILD_CREATE") refreshGuildReviews(api, keyOf(server, event.d.id));
}

/** Forgets a server that is no longer connected. */
export function forgetReviews(server: string): void {
  clearTimeout(timers.get(server));
  timers.delete(server);
  requests.delete(server);
  useReviews.setState((s) => without(s, server));
}

/** On sign-out. */
export function resetReviews(): void {
  for (const timer of timers.values()) clearTimeout(timer);
  timers.clear();
  requests.clear();
  useReviews.setState(NONE);
}

export const useGuildReviews = (key: Key): number => useReviews((s) => s.guilds[key] ?? 0);
export const useOperatorReviews = (server: string | null | undefined): number =>
  useReviews((s) => (server ? (s.reports[server] ?? 0) : 0));
/** Decorations are reviewed at the home server. */
export function useDecorationReviews(): number {
  const home = useChat((s) => s.homeServer);
  return useReviews((s) => (home ? (s.decorations[home] ?? 0) : 0));
}
