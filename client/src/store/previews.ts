// Link previews. Pages and images are fetched by the user's home server,
// never by the browser, so linked sites don't see the user's address.
// Settings are per device (browser profile).

import { useEffect, useState } from "react";
import { create } from "zustand";

import { ApiError } from "../api/client";
import type { LinkPreview } from "../api/types";
import { useSession } from "./session";

const PREF_KEY = "rookla.linkPreviews";

interface PreviewPrefs {
  /** Show previews of links (default on). */
  enabled: boolean;
  /**
   * Also in end-to-end encrypted conversations (default off): the home
   * server then learns which links were shared there.
   */
  encrypted: boolean;
}

function load(): PreviewPrefs {
  try {
    const raw = localStorage.getItem(PREF_KEY);
    const value = raw ? (JSON.parse(raw) as Partial<PreviewPrefs>) : {};
    return { enabled: value.enabled ?? true, encrypted: value.encrypted ?? false };
  } catch {
    return { enabled: true, encrypted: false };
  }
}

export const usePreviewPrefs = create<PreviewPrefs>(() => load());

export function setPreviewPrefs(patch: Partial<PreviewPrefs>): void {
  usePreviewPrefs.setState(patch);
  try {
    localStorage.setItem(PREF_KEY, JSON.stringify(usePreviewPrefs.getState()));
  } catch {
    // Applies to this tab only.
  }
}

/** Whether previews are shown in a channel. */
export function usePreviewsEnabled(encryptedChannel: boolean): boolean {
  return usePreviewPrefs((s) => s.enabled && (!encryptedChannel || s.encrypted));
}

// Keyed by home server and URL. Only definite answers are cached: "no
// preview" (404) is, for as long as the server keeps a failed fetch, and a
// failed request (offline, server error) isn't, so the next render tries
// again.
const previews = new Map<string, Promise<LinkPreview | null>>();
const images = new Map<string, Promise<string | null>>();
/** Object URLs handed out for preview images, released on sign-out. */
const objectUrls = new Set<string>();

/** Forgets every cached preview and releases the image object URLs. */
export function clearPreviewCache(): void {
  previews.clear();
  images.clear();
  for (const url of objectUrls) URL.revokeObjectURL(url);
  objectUrls.clear();
}

// A different (or no) home account must not see the previous one's cache.
useSession.subscribe((s, prev) => {
  if (s.api !== prev.api) clearPreviewCache();
});

function homeApi() {
  return useSession.getState().api;
}

/**
 * How long "no preview" is kept. The server answers it for a failed fetch
 * (maybe a site that was down) and fetches again after an hour.
 */
export const NO_PREVIEW_TTL_MS = 60 * 60_000;

/** Caches `load()` under `key`; a 404 is kept for a while, other failures not. */
function cached<T>(cache: Map<string, Promise<T | null>>, key: string, load: () => Promise<T | null>) {
  let p = cache.get(key);
  if (!p) {
    const pending: Promise<T | null> = load().catch((err: unknown) => {
      if (cache.get(key) === pending) {
        if (err instanceof ApiError && err.status === 404) {
          setTimeout(() => cache.get(key) === pending && cache.delete(key), NO_PREVIEW_TTL_MS);
        } else {
          cache.delete(key);
        }
      }
      return null;
    });
    p = pending;
    cache.set(key, p);
  }
  return p;
}

/** The preview of a URL (cached for the session); null if none. */
export function loadPreview(url: string): Promise<LinkPreview | null> {
  const api = homeApi();
  if (!api) return Promise.resolve(null);
  return cached(previews, `${api.serverName}|${url}`, () => api.linkPreview(url));
}

/** An object URL of a preview image loaded through the home server. */
export function loadPreviewImage(url: string): Promise<string | null> {
  const api = homeApi();
  if (!api) return Promise.resolve(null);
  return cached(images, `${api.serverName}|${url}`, async () => {
    const blob = await api.linkPreviewImage(url);
    if (!blob.type.startsWith("image/")) return null;
    // Signed out while loading: don't hand out (and leak) a new URL.
    if (homeApi() !== api) return null;
    const objectUrl = URL.createObjectURL(blob);
    objectUrls.add(objectUrl);
    return objectUrl;
  });
}

function useLoaded<T>(key: string | null, loader: (key: string) => Promise<T | null>): T | null {
  const [value, setValue] = useState<{ key: string; value: T | null } | null>(null);
  useEffect(() => {
    if (!key) return;
    let cancelled = false;
    void loader(key).then((v) => !cancelled && setValue({ key, value: v }));
    return () => {
      cancelled = true;
    };
  }, [key, loader]);
  return value && value.key === key ? value.value : null;
}

export function useLinkPreview(url: string): LinkPreview | null {
  return useLoaded(url, loadPreview);
}

export function usePreviewImage(url: string | undefined): string | null {
  return useLoaded(url ?? null, loadPreviewImage);
}
