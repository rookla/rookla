// Narrow screens (phones, the Android app) show one pane at a time: the
// navigation (guild rail + channel list) or the selected channel. Opening a
// channel switches to it; the back button, the browser's back and Android's
// back gesture return to the navigation.

import { onBackButtonPress } from "@tauri-apps/api/app";
import type { PluginListener } from "@tauri-apps/api/core";
import { useSyncExternalStore } from "react";
import { create } from "zustand";

import { isAndroidApp } from "../external";
import { useChat, type Key } from "./chat";

export const NARROW_QUERY = "(max-width: 600px)";

const query = typeof window !== "undefined" && window.matchMedia ? window.matchMedia(NARROW_QUERY) : null;

/** Up to this width the member list has no column; a button opens it instead. */
const COMPACT_QUERY = "(max-width: 900px)";

const compactQuery = typeof window !== "undefined" && window.matchMedia ? window.matchMedia(COMPACT_QUERY) : null;

function useMediaQuery(media: MediaQueryList | null): boolean {
  return useSyncExternalStore(
    (onChange) => {
      media?.addEventListener("change", onChange);
      return () => media?.removeEventListener("change", onChange);
    },
    () => media?.matches ?? false,
  );
}

/** Whether the screen is narrow enough for the one-pane layout. */
export function useNarrow(): boolean {
  return useMediaQuery(query);
}

/** Whether the member list's column is hidden. */
export function useCompact(): boolean {
  return useMediaQuery(compactQuery);
}

/** Whether the selected channel is on screen (narrow ones may show the navigation instead). */
const contentVisible = (narrow: boolean, pane: Pane) => !narrow || pane === "content";

/** The channel on screen, if any. */
export function openChannel(): Key | null {
  const visible = contentVisible(query?.matches ?? false, usePane.getState().pane);
  return visible ? useChat.getState().selection.channelId : null;
}

/** Hook variant of `openChannel`. */
export function useOpenChannel(): Key | null {
  const narrow = useNarrow();
  const pane = usePane((s) => s.pane);
  const selected = useChat((s) => s.selection.channelId);
  return contentVisible(narrow, pane) ? selected : null;
}

export type Pane = "nav" | "content";

/** `members`: whether the member list is open on top (compact layouts only). */
export const usePane = create<{ pane: Pane; members: boolean }>(() => ({ pane: "nav", members: false }));

/** Marks the history entry pushed for the content pane. */
const HISTORY_KEY = "rooklaPane";

/** Marks the history entry pushed for the member list, on top of the pane's. */
const MEMBERS_KEY = "rooklaMembers";

function historyState(): Record<string, unknown> {
  const state: unknown = typeof history !== "undefined" ? history.state : null;
  return typeof state === "object" && state !== null ? (state as Record<string, unknown>) : {};
}

function ownHistoryEntry(): boolean {
  return historyState()[HISTORY_KEY] === "content";
}

function membersHistoryEntry(): boolean {
  return historyState()[MEMBERS_KEY] === true;
}

/** Opens the member list on top of the channel; "back" closes it. */
export function showMembers(): void {
  if (usePane.getState().members) return;
  usePane.setState({ members: true });
  if (!membersHistoryEntry()) history.pushState({ ...historyState(), [MEMBERS_KEY]: true }, "");
}

export function closeMembers(): void {
  if (!usePane.getState().members) return;
  usePane.setState({ members: false });
  if (membersHistoryEntry()) history.back();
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
  if (membersHistoryEntry()) {
    // Leave the member list's entry too, not just the pane's below it.
    usePane.setState({ pane: "nav", members: false });
    history.go(ownHistoryEntry() ? -2 : -1);
    return;
  }
  // Going back through our own history entry keeps history and pane in step;
  // the popstate listener below switches the pane.
  if (ownHistoryEntry()) history.back();
  else usePane.setState({ pane: "nav" });
}

if (typeof window !== "undefined") {
  window.addEventListener("popstate", () => {
    if (usePane.getState().members && !membersHistoryEntry()) {
      usePane.setState({ members: false });
      return;
    }
    if (!ownHistoryEntry() && usePane.getState().pane === "content") usePane.setState({ pane: "nav" });
  });

  // Android's back button doesn't follow the web view's history reliably;
  // it closes the member list or returns from the content pane, otherwise
  // the system handles it (leaving the app).
  // Rotating into the one-pane layout while content is shown: add the history
  // entry that showContent() would have added, so back returns to the list.
  query?.addEventListener("change", () => {
    if (query.matches && usePane.getState().pane === "content" && !ownHistoryEntry()) {
      history.pushState({ [HISTORY_KEY]: "content" }, "");
    }
  });

  // Wide enough for the column again: the overlay would show it twice.
  compactQuery?.addEventListener("change", () => {
    if (!compactQuery.matches) closeMembers();
  });

  if (isAndroidApp()) {
    let listener: Promise<PluginListener> | null = null;
    // Re-evaluated when the pane changes and when the width crosses the
    // breakpoint (rotation, resizing), so the handler is never missing or
    // left active in the two-pane layout.
    const sync = () => {
      const { pane, members } = usePane.getState();
      const wanted = members || (pane === "content" && (query?.matches ?? false));
      if (wanted && !listener) {
        listener = onBackButtonPress(() => (usePane.getState().members ? closeMembers() : showNav()));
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
