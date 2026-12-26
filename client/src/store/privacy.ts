// DM privacy and blocking. Settings live at the home server; the store
// holds them (from READY / PRIVACY_UPDATE) so every view can check them.

import { blockUser, unblockUser, updatePrivacy } from "../api/moderation";
import type { DmPolicy } from "../api/types";
import { keyOf, serverOf, useChat, type ChannelEntry, type Key } from "./chat";
import { useSession } from "./session";
import { useVoice } from "./voice";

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

/** Opens (or creates) the DM with `handle` and selects it (also one I closed). Returns its key. */
export async function openDmWith(handle: string): Promise<Key> {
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
    const key = keyOf(hosted.server, hosted.channel_id);
    useChat.getState().select("@me", key);
    return key;
  }
  const channel = await api.openDm(handle);
  useChat.getState().upsertDm(channel, server);
  const key = keyOf(server, channel.id);
  useChat.getState().select("@me", key);
  return key;
}

/** Whether the server hosting the DM with `handle` (mine for a new one) offers calls. */
export function useCanCall(handle: string): boolean {
  return useChat((s) => {
    const server = s.remoteDms.find((d) => d.with === handle)?.server ?? s.homeServer;
    return !!server && !!s.voiceAvailable[server];
  });
}

/** Opens the DM with `handle` and starts its call, or joins the one going on. */
export async function callUser(handle: string): Promise<void> {
  const key = await openDmWith(handle);
  const channel = useChat.getState().dms[key];
  const api = useSession.getState().clients[serverOf(key)];
  if (!channel || !api) throw new Error("not connected");
  await useVoice.getState().join(channel, "@me", api);
}

/**
 * Closes a DM: it leaves my list (on all my devices) until someone writes
 * or I open it again. Nothing is deleted, the other side keeps it.
 */
export async function closeDm(dm: ChannelEntry): Promise<void> {
  const api = useSession.getState().clients[dm.server];
  if (!api) throw new Error("not connected");
  const before = useChat.getState().dms[dm.key];
  await api.closeDm(dm.id);
  // The gateway confirms it; don't wait for that. If the entry changed, it
  // was quicker, and a new message may have brought the DM back already.
  if (useChat.getState().dms[dm.key] !== before) return;
  useChat.getState().apply({ t: "CHANNEL_DELETE", d: { id: dm.id, guild_id: null } }, dm.server);
}
