// Self-written profiles (bio, colours). Always asked from the
// user's own home server, which fetches other servers' users there.

import { useEffect, useState } from "react";

import type { ApiClient } from "../api/client";
import type { UpdateProfileRequest, User, UserProfile } from "../api/types";
import { useChat } from "./chat";
import { useSession } from "./session";

export const BIO_MAX = 500;
const TTL_MS = 5 * 60 * 1000;

const cache = new Map<string, { at: number; value: Promise<UserProfile | null> }>();

function homeApi() {
  const api = useSession.getState().api;
  if (!api) throw new Error("not logged in");
  return api;
}

/** A user's profile (cached for a few minutes); null if they have none. */
export function loadProfile(handle: string): Promise<UserProfile | null> {
  const hit = cache.get(handle);
  if (hit && Date.now() - hit.at < TTL_MS) return hit.value;
  const value = homeApi()
    .request<UserProfile>("GET", `/profiles?handle=${encodeURIComponent(handle)}`)
    .catch(() => null);
  cache.set(handle, { at: Date.now(), value });
  return value;
}

export function useProfile(handle: string | undefined): UserProfile | null | undefined {
  const [state, setState] = useState<{ handle?: string; profile: UserProfile | null | undefined }>({ profile: undefined });
  useEffect(() => {
    if (!handle) return;
    let alive = true;
    void loadProfile(handle).then((profile) => alive && setState({ handle, profile }));
    return () => {
      alive = false;
    };
  }, [handle]);
  return state.handle === handle ? state.profile : undefined;
}

export function myProfile(): Promise<UserProfile> {
  return homeApi().request<UserProfile>("GET", "/users/@me/profile");
}

/** `api`: the home client the form was opened with, so the account can't change in between. */
export async function updateMyProfile(api: ApiClient, handle: string, patch: UpdateProfileRequest): Promise<UserProfile> {
  const profile = await api.request<UserProfile>("PATCH", "/users/@me/profile", patch);
  rememberProfile(handle, profile);
  return profile;
}

/** Shows my own user as `api` just returned it, unless another account is signed in by now. */
export function applyMe(api: ApiClient, user: User): void {
  if (useSession.getState().api !== api) return;
  useChat.setState((s) => ({
    me: user,
      meByServer: s.homeServer ? { ...s.meByServer, [s.homeServer]: user } : s.meByServer,
  }));
}

/** Puts a profile the server just returned into the cache. */
export function rememberProfile(handle: string, profile: UserProfile): void {
  cache.set(handle, { at: Date.now(), value: Promise.resolve(profile) });
}
