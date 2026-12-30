// Invite links that open Rookla: `rookla://invite/…` in the apps and
// `https://server/invite/…` in the web client. The invite waits here until
// the user is signed in, then the join dialog shows it.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { create } from "zustand";

import { formatInvite, parseInvite } from "../api/invites";
import { isDesktopApp } from "../external";

export const useInviteLink = create<{ invite: string | null }>(() => ({ invite: null }));

/** The last link that was handled: the app still names it after a reload. */
const HANDLED_KEY = "rookla.handledLink";

/** Accepts a link from outside; anything but an invite is ignored. */
export function openInviteLink(link: string): boolean {
  const ref = parseInvite(link, "");
  if (!ref) return false;
  useInviteLink.setState({ invite: formatInvite(ref.code, ref.server) });
  return true;
}

/** Whether the page was opened through an invite link. */
const isInvitePath = () => window.location.pathname.startsWith("/invite/");

export function clearInviteLink(): void {
  useInviteLink.setState({ invite: null });
  if (isInvitePath()) window.history.replaceState(window.history.state, "", "/");
}

export function watchInviteLinks(): void {
  if (!isDesktopApp()) {
    if (isInvitePath() && !openInviteLink(window.location.href)) clearInviteLink();
    return;
  }
  const open = (urls: string[] | null) => {
    if (!urls?.length) return;
    sessionStorage.setItem(HANDLED_KEY, urls.join(" "));
    urls.some(openInviteLink);
  };
  void listen<string[]>("deep-link://new-url", (e) => open(e.payload)).catch((err: unknown) =>
    console.warn("[links] listener failed", err),
  );
  // The link that started the app.
  void invoke<string[] | null>("plugin:deep-link|get_current")
    .then((urls) => {
      if (urls?.join(" ") !== sessionStorage.getItem(HANDLED_KEY)) open(urls);
    })
    .catch((err: unknown) => console.warn("[links] start link", err));
}
