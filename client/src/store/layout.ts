// The order of a guild's sidebar: uncategorized channels first, then the
// categories by position, channels inside each by position (ties by id).

import type { ChannelCategory, ChannelPlacement } from "../api/types";
import type { ChannelEntry, GuildEntry } from "./chat";

export interface SidebarGroup {
  /** `null` for the channels without a category. */
  category: ChannelCategory | null;
  channels: ChannelEntry[];
}

const byPosition = (a: { position: number; id: string }, b: { position: number; id: string }) =>
  a.position - b.position || (BigInt(a.id) < BigInt(b.id) ? -1 : BigInt(a.id) > BigInt(b.id) ? 1 : 0);

export function sortCategories(categories: ChannelCategory[]): ChannelCategory[] {
  return categories.slice().sort(byPosition);
}

/** Groups in display order. Channels of unknown categories count as uncategorized. */
export function sidebarGroups(guild: Pick<GuildEntry, "channels" | "categories">): SidebarGroup[] {
  const categories = sortCategories(guild.categories);
  const uncategorized: SidebarGroup = { category: null, channels: [] };
  const groups: SidebarGroup[] = [uncategorized];
  const index = new Map<string, SidebarGroup>();
  for (const category of categories) {
    const group = { category, channels: [] };
    index.set(category.id, group);
    groups.push(group);
  }
  for (const channel of guild.channels.slice().sort(byPosition)) {
    const id = channel.category_id;
    ((id && index.get(id)) || uncategorized).channels.push(channel);
  }
  return groups;
}

/** All channels in sidebar order. */
export function sidebarOrder(guild: Pick<GuildEntry, "channels" | "categories">): ChannelEntry[] {
  return sidebarGroups(guild).flatMap((g) => g.channels);
}

/** Where a dragged channel is dropped: into a group, before a channel (or at the end). */
export interface ChannelDrop {
  categoryId: string | null;
  beforeId: string | null;
}

/**
 * Placements that move `channelId` to `drop`: the target group's visible
 * channels renumbered 0..n in their new order (only changed ones).
 */
export function channelMove(
  guild: Pick<GuildEntry, "channels" | "categories">,
  channelId: string,
  drop: ChannelDrop,
): ChannelPlacement[] {
  const groups = sidebarGroups(guild);
  const moving = guild.channels.find((c) => c.id === channelId);
  const target = groups.find((g) => (g.category?.id ?? null) === drop.categoryId);
  if (!moving || !target) return [];
  const list = target.channels.filter((c) => c.id !== channelId);
  const at = drop.beforeId ? list.findIndex((c) => c.id === drop.beforeId) : -1;
  list.splice(at < 0 ? list.length : at, 0, moving);
  return list.flatMap((c, position) =>
    c.position === position && (c.category_id ?? null) === drop.categoryId
      ? []
      : [{ id: c.id, position, category_id: drop.categoryId }],
  );
}

/** Category ids after moving `categoryId` before `beforeId` (or to the end). */
export function categoryMove(categories: ChannelCategory[], categoryId: string, beforeId: string | null): string[] {
  const ids = sortCategories(categories)
    .map((c) => c.id)
    .filter((id) => id !== categoryId);
  const at = beforeId ? ids.indexOf(beforeId) : -1;
  ids.splice(at < 0 ? ids.length : at, 0, categoryId);
  return ids;
}
