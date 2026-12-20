import type { TFunction } from "i18next";

import type { ApiClient } from "../api/client";
import type { Channel } from "../api/types";
import { useChat, type GuildEntry } from "../store/chat";
import { channelMove, moveChangesPermissions, type ChannelDrop } from "../store/layout";
import { confirmDialog } from "./dialogs";

/** Applies a channel the server answered an edit with. */
export function applyChannel(channel: Channel, server: string): void {
  // An edit can hide the channel from its editor; the server then omits
  // my_permissions, so check for undefined as well as null.
  if (channel.guild_id && channel.my_permissions == null) {
    useChat.getState().apply({ t: "CHANNEL_DELETE", d: { id: channel.id, guild_id: channel.guild_id } }, server);
    return;
  }
  useChat.getState().apply({ t: "CHANNEL_UPDATE", d: channel }, server);
}

/**
 * Moves a channel, after a confirmation if it would inherit other
 * permissions at its new place (a hidden channel could become visible).
 */
export async function moveChannel(
  t: TFunction,
  api: Pick<ApiClient, "placeChannels">,
  guild: GuildEntry,
  channelId: string,
  drop: ChannelDrop,
): Promise<void> {
  const placements = channelMove(guild, channelId, drop);
  if (!placements.length) return;
  if (moveChangesPermissions(guild, channelId, drop.categoryId)) {
    const name = guild.channels.find((c) => c.id === channelId)?.name;
    const ok = await confirmDialog({
      title: t("sidebar.moveChannel.title"),
      message: t("sidebar.moveChannel.message", { name }),
      confirmLabel: t("sidebar.moveChannel.confirm"),
    });
    if (!ok) return;
  }
  for (const c of await api.placeChannels(guild.id, placements)) applyChannel(c, guild.server);
}
