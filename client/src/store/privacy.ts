// DM privacy and blocking. Settings live at the home server; the store
// holds them (from READY / PRIVACY_UPDATE) so every view can check them.

import { blockUser, unblockUser, updatePrivacy } from "../api/moderation";
import type { DmPolicy } from "../api/types";
import { keyOf, useChat, type ChannelEntry } from "./chat";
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

/** Opens (or creates) the DM with `handle` and selects it (also one I closed). */
export async function openDmWith(handle: string): Promise<void> {
  const api = homeApi();
  const server = api.serverName;
  // Reuse a DM with this person that is hosted on their server.
  const hosted = useChat.getState().remoteDms.find((d) => d.with === handle);
  if (hosted) {
    const remote = await useSession.getState().connectRemote(hosted.server);
    // Opening it there also brings it back if I closed it.
    if (!(keyOf(hosted.server, hosted.channel_id) in useChat.getState().dms)) {
      useChat.getState().upsertDm(await remote.openDm(handle), hosted.server);
    }
    useChat.getState().select("@me", keyOf(hosted.server, hosted.channel_id));
    return;
  }
  const channel = await api.openDm(handle);
  useChat.getState().upsertDm(channel, server);
  useChat.getState().select("@me", keyOf(server, channel.id));
}

/**
 * Closes a DM: it leaves my list (on all my devices) until someone writes
 * or I open it again. Nothing is deleted, the other side keeps it.
 */
export async function closeDm(dm: ChannelEntry): Promise<void> {
  const api = useSession.getState().clients[dm.server];
  if (!api) throw new Error("not connected");
  await api.closeDm(dm.id);
  // The gateway confirms it; don't wait for that.
  useChat.getState().apply({ t: "CHANNEL_DELETE", d: { id: dm.id, guild_id: null } }, dm.server);
}
