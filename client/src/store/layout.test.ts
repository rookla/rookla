import { describe, expect, it } from "vitest";

import type { ChannelCategory, ChannelKind } from "../api/types";
import { channelEntry, type GuildEntry } from "./chat";
import { categoryMove, channelMove, moveChangesPermissions, sidebarGroups, sidebarOrder } from "./layout";

const SERVER = "home.example";

const channel = (id: string, position: number, category_id: string | null = null, kind: ChannelKind = "text") =>
  channelEntry({ id, kind, guild_id: "1", name: id, topic: null, position, category_id }, SERVER);

const category = (id: string, position: number): ChannelCategory => ({ id, guild_id: "1", name: id, position });

const guild = (): Pick<GuildEntry, "channels" | "categories"> => ({
  categories: [category("200", 1), category("100", 0)],
  channels: [
    channel("11", 1),
    channel("10", 0),
    channel("21", 0, "200"),
    channel("12", 1, "100", "voice"),
    channel("13", 0, "100"),
    // Its category is gone: shown as uncategorized.
    channel("30", 5, "999"),
  ],
});

describe("sidebar layout", () => {
  it("groups uncategorized channels first, then categories by position", () => {
    const groups = sidebarGroups(guild());
    expect(groups.map((g) => g.category?.id ?? null)).toEqual([null, "100", "200"]);
    expect(groups.map((g) => g.channels.map((c) => c.id))).toEqual([["10", "11", "30"], ["13", "12"], ["21"]]);
    expect(sidebarOrder(guild()).map((c) => c.id)).toEqual(["10", "11", "30", "13", "12", "21"]);
  });

  it("moves a channel into another category before a channel", () => {
    expect(channelMove(guild(), "10", { categoryId: "100", beforeId: "12" })).toEqual([
      { id: "10", position: 1, category_id: "100" },
      { id: "12", position: 2, category_id: "100" },
    ]);
  });

  it("moves a channel to the end of a group and only sends changes", () => {
    expect(channelMove(guild(), "13", { categoryId: null, beforeId: null })).toEqual([
      { id: "30", position: 2, category_id: null },
      { id: "13", position: 3, category_id: null },
    ]);
    // Already in place.
    expect(channelMove(guild(), "13", { categoryId: "100", beforeId: "12" })).toEqual([]);
  });

  it("keeps text channels before voice channels inside a group", () => {
    const g = guild();
    g.channels.push(channel("14", 0, "100", "voice"), channel("15", 9, "100"));
    expect(sidebarGroups(g)[1]?.channels.map((c) => c.id)).toEqual(["13", "15", "14", "12"]);
    // A voice channel dropped before a text channel lands first among the voice channels.
    expect(channelMove(g, "12", { categoryId: "100", beforeId: "13" })).toEqual([
      { id: "15", position: 1, category_id: "100" },
      { id: "12", position: 2, category_id: "100" },
      { id: "14", position: 3, category_id: "100" },
    ]);
    // A text channel dropped at the end stays before the voice channels.
    expect(channelMove(g, "10", { categoryId: "100", beforeId: null })).toEqual([
      { id: "15", position: 1, category_id: "100" },
      { id: "10", position: 2, category_id: "100" },
      { id: "14", position: 3, category_id: "100" },
      { id: "12", position: 4, category_id: "100" },
    ]);
  });

  it("reorders categories", () => {
    const { categories } = guild();
    expect(categoryMove(categories, "200", "100")).toEqual(["200", "100"]);
    expect(categoryMove(categories, "100", null)).toEqual(["200", "100"]);
  });

  it("notices moves that change inherited permissions", () => {
    const g = guild();
    const hidden = { id: "1", kind: "role" as const, allow: "0", deny: "1" };
    const id = g.channels.find((c) => !c.category_id)!.id;
    expect(moveChangesPermissions(g, id, "200")).toBe(false);
    g.categories = g.categories.map((c) => (c.id === "200" ? { ...c, overwrites: [hidden] } : c));
    expect(moveChangesPermissions(g, id, "200")).toBe(true);
    expect(moveChangesPermissions(g, id, "100")).toBe(false);
    // The channel already sets that bit itself.
    g.channels = g.channels.map((c) => (c.id === id ? { ...c, overwrites: [hidden] } : c));
    expect(moveChangesPermissions(g, id, "200")).toBe(false);
  });
});
