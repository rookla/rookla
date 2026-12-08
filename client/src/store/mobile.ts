// Narrow screens (phones, the Android app) show one pane at a time: the
// navigation (guild rail + channel list) or the selected channel. Opening a
// channel switches to it; the back button, the browser's back and Android's
// back gesture return to the navigation.

import { onBackButtonPress } from "@tauri-apps/api/app";
import type { PluginListener } from "@tauri-apps/api/core";
import { useSyncExternalStore } from "react";
import { create } from "zustand";

import { isAndroidApp } from "../external";

export const NARROW_QUERY = "(max-width: 600px)";

const query = typeof window !== "undefined" && window.matchMedia ? window.matchMedia(NARROW_QUERY) : null;

/** Whether the screen is narrow enough for the one-pane layout. */
export function useNarrow(): boolean {
  return useSyncExternalStore(
    (onChange) => {
      query?.addEventListener("change", onChange);
      return () => query?.removeEventListener("change", onChange);
    },
    () => query?.matches ?? false,
  );
}

export type Pane = "nav" | "content";

export const usePane = create<{ pane: Pane }>(() => ({ pane: "nav" }));

/** Marks the history entry pushed for the content pane. */
const HISTORY_KEY = "rooklaPane";

function ownHistoryEntry(): boolean {
  const state: unknown = typeof history !== "undefined" ? history.state : null;
  return typeof state === "object" && state !== null && (state as Record<string, unknown>)[HISTORY_KEY] === "content";
}

/** Shows the selected channel. On narrow screens "back" returns to the navigation. */
export function showContent(): void {
  if (usePane.getState().pane === "content") return;
  usePane.setState({ pane: "content" });
  if (query?.matches && !ownHistoryEntry()) history.pushState({ [HISTORY_KEY]: "content" }, "");
}

/** Shows the navigation (guilds and channels). */
export function showNav(): void {
  if (usePane.getState().pane === "nav") return;
  // Going back through our own history entry keeps history and pane in step;
  // the popstate listener below switches the pane.
  if (ownHistoryEntry()) history.back();
  else usePane.setState({ pane: "nav" });
}

if (typeof window !== "undefined") {
  window.addEventListener("popstate", () => {
    if (!ownHistoryEntry() && usePane.getState().pane === "content") usePane.setState({ pane: "nav" });
  });

  // Android's back button doesn't follow the web view's history reliably;
  // while the content pane is open it returns to the navigation, otherwise
  // the system handles it (leaving the app).
  // Rotating into the one-pane layout while content is shown: add the history
  // entry that showContent() would have added, so back returns to the list.
  query?.addEventListener("change", () => {
    if (query.matches && usePane.getState().pane === "content" && !ownHistoryEntry()) {
      history.pushState({ [HISTORY_KEY]: "content" }, "");
    }
  });

  if (isAndroidApp()) {
    let listener: Promise<PluginListener> | null = null;
    // Re-evaluated when the pane changes and when the width crosses the
    // breakpoint (rotation, resizing), so the handler is never missing or
    // left active in the two-pane layout.
    const sync = () => {
      const wanted = usePane.getState().pane === "content" && (query?.matches ?? false);
      if (wanted && !listener) {
        listener = onBackButtonPress(() => showNav());
        listener.catch((err: unknown) => {
          console.warn("[mobile] back button", err);
          listener = null;
        });
      } else if (!wanted && listener) {
        const current = listener;
        listener = null;
        void current.then((l) => l.unregister()).catch(() => {});
      }
    };
    usePane.subscribe(sync);
    query?.addEventListener("change", sync);
  }
}
