// Link previews. Pages and images are fetched by the user's home server,
// never by the browser, so linked sites don't see the user's address.
// Settings are per device (browser profile).

import { useEffect, useState } from "react";
import { create } from "zustand";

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

const previews = new Map<string, Promise<LinkPreview | null>>();
const images = new Map<string, Promise<string | null>>();

function homeApi() {
  return useSession.getState().api;
}

/** The preview of a URL (cached for the session); null if none. */
export function loadPreview(url: string): Promise<LinkPreview | null> {
  let p = previews.get(url);
  if (!p) {
    const api = homeApi();
    if (!api) return Promise.resolve(null);
    p = api.linkPreview(url).catch(() => null);
    previews.set(url, p);
  }
  return p;
}

/** An object URL of a preview image loaded through the home server. */
export function loadPreviewImage(url: string): Promise<string | null> {
  let p = images.get(url);
  if (!p) {
    const api = homeApi();
    if (!api) return Promise.resolve(null);
    p = api
      .linkPreviewImage(url)
      .then((blob) => (blob.type.startsWith("image/") ? URL.createObjectURL(blob) : null))
      .catch(() => null);
    images.set(url, p);
  }
  return p;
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
