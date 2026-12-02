// Guild member lists. Small guilds (up to MEMBER_LIST_FULL_MAX members) are
// loaded completely, as the UI always did. In larger guilds the store holds
// only the members seen so far: pages loaded for the member list, members
// looked up by id (message authors, mentions, online members, audit log
// targets) and search results (mention autocomplete, pickers).

import { useEffect, useState } from "react";
import { create } from "zustand";

import type { ApiClient } from "../api/client";
import type { Id, Member } from "../api/types";
import { serverOf, useChat, type Key } from "./chat";
import { useSession } from "./session";

/** Guilds up to this size are loaded completely (server: `MEMBER_LIST_FULL_MAX`). */
export const MEMBER_LIST_FULL_MAX = 1000;
/** Members per page in large guilds. */
export const MEMBER_PAGE = 100;
/** Ids per lookup request (server: `MEMBER_LOOKUP_MAX`). */
const LOOKUP_MAX = 100;

interface Paging {
  /** Every member is in the store (and kept current by the gateway). */
  complete: boolean;
  /** Last member of the loaded pages, to continue behind. */
  after: Id | null;
  /** No more pages. */
  end: boolean;
  loading: boolean;
}

interface MembersState {
  paging: Record<Key, Paging>;
}

export const useMemberPaging = create<MembersState>(() => ({ paging: {} }));

function setPaging(key: Key, patch: Partial<Paging>) {
  useMemberPaging.setState((s) => {
    const current = s.paging[key] ?? { complete: false, after: null, end: false, loading: false };
    return { paging: { ...s.paging, [key]: { ...current, ...patch } } };
  });
}

function apiFor(guildKey: Key): ApiClient | undefined {
  return useSession.getState().clients[serverOf(guildKey)];
}

function guildId(guildKey: Key): Id | undefined {
  return useChat.getState().guilds[guildKey]?.id;
}

/** Whether a guild is too large to load completely. */
export function isLarge(guildKey: Key): boolean {
  return (useChat.getState().guilds[guildKey]?.member_count ?? 0) > MEMBER_LIST_FULL_MAX;
}

/** Whether all members of the guild are known. */
export function isComplete(guildKey: Key): boolean {
  return !!useMemberPaging.getState().paging[guildKey]?.complete;
}

const loading = new Map<Key, Promise<void>>();

/** Loads a small guild completely, or the first page of a large one. */
export function loadMembers(guildKey: Key): Promise<void> {
  const running = loading.get(guildKey);
  if (running) return running;
  const api = apiFor(guildKey);
  const id = guildId(guildKey);
  if (!api || !id) return Promise.resolve();
  const p = (async () => {
    if (!isLarge(guildKey)) {
      const list = await api.members(id);
      useChat.getState().setMembers(guildKey, list);
      setPaging(guildKey, { complete: true, end: true, after: null });
      return;
    }
    if (!useChat.getState().members[guildKey]) useChat.getState().setMembers(guildKey, []);
    setPaging(guildKey, { complete: false });
    await loadMoreMembers(guildKey);
    // Everyone online shows up in the member list.
    const online = useChat.getState().guilds[guildKey]?.presences?.map((p) => p.user_id) ?? [];
    await ensureMembers(guildKey, online);
  })().finally(() => loading.delete(guildKey));
  loading.set(guildKey, p);
  return p;
}

/** Loads the next page of a large guild's members. */
export async function loadMoreMembers(guildKey: Key): Promise<void> {
  const api = apiFor(guildKey);
  const id = guildId(guildKey);
  const paging = useMemberPaging.getState().paging[guildKey];
  if (!api || !id || paging?.complete || paging?.end || paging?.loading) return;
  setPaging(guildKey, { loading: true });
  try {
    const page = await api.memberPage(id, paging?.after ?? undefined, MEMBER_PAGE);
    addMembers(guildKey, page);
    setPaging(guildKey, {
      after: page.length ? page[page.length - 1]!.user.id : (paging?.after ?? null),
      end: page.length < MEMBER_PAGE,
    });
  } finally {
    setPaging(guildKey, { loading: false });
  }
}

/** Adds members to the store, replacing older copies. */
export function addMembers(guildKey: Key, list: Member[]): void {
  if (!list.length) return;
  const current = useChat.getState().members[guildKey] ?? [];
  const ids = new Set(list.map((m) => m.user.id));
  useChat.getState().setMembers(guildKey, [...current.filter((m) => !ids.has(m.user.id)), ...list]);
}

// Lookups by id are collected for a moment and sent in batches.
const pending = new Map<Key, Set<Id>>();
/** Ids asked for that aren't members (left the guild): not asked again. */
const notMembers = new Map<Key, Set<Id>>();
const inFlight = new Map<Key, Set<Id>>();
let flushTimer: ReturnType<typeof setTimeout> | null = null;
let waiters: (() => void)[] = [];

/** Makes sure the given users' member entries are loaded (large guilds). */
export function ensureMembers(guildKey: Key, ids: Iterable<Id>): Promise<void> {
  if (!guildKey || isComplete(guildKey) || !isLarge(guildKey)) return Promise.resolve();
  const known = new Set((useChat.getState().members[guildKey] ?? []).map((m) => m.user.id));
  const skip = notMembers.get(guildKey);
  const flying = inFlight.get(guildKey);
  let added = false;
  for (const id of ids) {
    if (known.has(id) || skip?.has(id) || flying?.has(id)) continue;
    let set = pending.get(guildKey);
    if (!set) pending.set(guildKey, (set = new Set()));
    set.add(id);
    added = true;
  }
  if (!added) return Promise.resolve();
  flushTimer ??= setTimeout(() => void flush(), 50);
  return new Promise((resolve) => waiters.push(resolve));
}

async function flush() {
  flushTimer = null;
  const batch = [...pending.entries()];
  pending.clear();
  const done = waiters;
  waiters = [];
  await Promise.all(
    batch.map(async ([guildKey, ids]) => {
      const api = apiFor(guildKey);
      const id = guildId(guildKey);
      if (!api || !id) return;
      const all = [...ids];
      let flying = inFlight.get(guildKey);
      if (!flying) inFlight.set(guildKey, (flying = new Set()));
      for (const x of all) flying.add(x);
      try {
        for (let i = 0; i < all.length; i += LOOKUP_MAX) {
          const chunk = all.slice(i, i + LOOKUP_MAX);
          const found = await api.lookupMembers(id, chunk);
          addMembers(guildKey, found);
          const missing = chunk.filter((x) => !found.some((m) => m.user.id === x));
          if (missing.length) {
            let set = notMembers.get(guildKey);
            if (!set) notMembers.set(guildKey, (set = new Set()));
            for (const x of missing) set.add(x);
          }
        }
      } catch {
        // Shown as unknown; asked again next time.
      } finally {
        for (const x of all) flying.delete(x);
      }
    }),
  );
  for (const resolve of done) resolve();
}

/** Forgets everything about a server's guilds (sign-out, server dropped). */
export function forgetMembers(server: string): void {
  const drop = <V>(map: Map<Key, V>) => {
    for (const key of [...map.keys()]) if (serverOf(key) === server) map.delete(key);
  };
  drop(pending);
  drop(notMembers);
  drop(inFlight);
  drop(loading);
  useMemberPaging.setState((s) => ({
    paging: Object.fromEntries(Object.entries(s.paging).filter(([k]) => serverOf(k) !== server)),
  }));
}

/** Loads the given members of a large guild while mounted. */
export function useEnsureMembers(guildKey: Key | null | undefined, ids: Id[]): void {
  const joined = ids.join(",");
  const large = useChat((s) => (guildKey ? (s.guilds[guildKey]?.member_count ?? 0) > MEMBER_LIST_FULL_MAX : false));
  useEffect(() => {
    if (guildKey && large && joined) void ensureMembers(guildKey, joined.split(","));
  }, [guildKey, large, joined]);
}

/**
 * Searches a large guild's members on the server as the user types and
 * adds the results to the store (small guilds are complete already).
 * Returns whether a search is running.
 */
export function useMemberSearch(guildKey: Key | null | undefined, query: string): boolean {
  const [busy, setBusy] = useState(false);
  const complete = useMemberPaging((s) => (guildKey ? !!s.paging[guildKey]?.complete : true));
  useEffect(() => {
    const q = query.trim();
    if (!guildKey || complete || !q || !isLarge(guildKey)) return;
    const api = apiFor(guildKey);
    const id = guildId(guildKey);
    if (!api || !id) return;
    let cancelled = false;
    const timer = setTimeout(() => {
      setBusy(true);
      api
        .searchMembers(id, q)
        .then((list) => addMembers(guildKey, list))
        .catch(() => {})
        .finally(() => !cancelled && setBusy(false));
    }, 250);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [guildKey, complete, query]);
  return busy;
}

