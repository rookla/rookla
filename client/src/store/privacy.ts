// DM privacy and blocking. Settings live at the home server; the store
// holds them (from READY / PRIVACY_UPDATE) so every view can check them.

import { blockUser, unblockUser, updatePrivacy } from "../api/moderation";
import type { DmPolicy } from "../api/types";
import { keyOf, useChat } from "./chat";
import { useSession } from "./session";

function homeApi() {
  const api = useSession.getState().api;
  if (!api) throw new Error("not logged in");
  return api;
}

/** Whether the user has blocked `handle`. */
export function useIsBlocked(handle: string | undefined): boolean {
  return useChat((s) => !!handle && !!s.privacy?.blocked.includes(handle));
}

export async function setBlocked(handle: string, blocked: boolean): Promise<void> {
  const api = homeApi();
  const privacy = blocked ? await blockUser(api, handle) : await unblockUser(api, handle);
  useChat.setState({ privacy });
}

export async function setDmPolicy(policy: DmPolicy): Promise<void> {
  useChat.setState({ privacy: await updatePrivacy(homeApi(), policy) });
}

/** Normalizes user input ("bob", "@bob", "@bob:server") to a handle. */
export function toHandle(input: string, homeServer: string): string {
  let handle = input.trim();
  if (!handle.startsWith("@")) handle = `@${handle}`;
  if (!handle.includes(":")) handle = `${handle}:${homeServer}`;
  return handle;
}

/** Opens (or creates) the DM with `handle` and selects it. */
export async function openDmWith(handle: string): Promise<void> {
  const api = homeApi();
  const server = api.serverName;
  // Reuse a DM with this person that is hosted on their server.
  const hosted = useChat.getState().remoteDms.find((d) => d.with === handle);
  if (hosted) {
    await useSession.getState().connectRemote(hosted.server);
    useChat.getState().select("@me", keyOf(hosted.server, hosted.channel_id));
    return;
  }
  const channel = await api.openDm(handle);
  useChat.getState().upsertDm(channel, server);
  useChat.getState().select("@me", keyOf(server, channel.id));
}
