import { beforeEach, describe, expect, it } from "vitest";

import type { GuildDetail, Message } from "../api/types";
import { insertMessage, useChat } from "./chat";

const user = { id: "1", handle: "@a:x", display_name: "A" };
const msg = (id: string, content = id): Message => ({
  id,
  channel_id: "10",
  author: user,
  content,
  created_at: "2026-01-01T00:00:00Z",
  edited_at: null,
});

const guild: GuildDetail = {
  id: "100",
  name: "G",
  owner_id: "1",
  created_at: "2026-01-01T00:00:00Z",
  roles: [],
  my_permissions: "0",
  channels: [
    { id: "12", kind: "text", guild_id: "100", name: "b", topic: null, position: 1 },
    { id: "11", kind: "text", guild_id: "100", name: "a", topic: null, position: 0 },
  ],
};

describe("insertMessage", () => {
  it("keeps messages sorted by numeric id and replaces duplicates", () => {
    let items = [msg("9")];
    items = insertMessage(items, msg("10"));
    items = insertMessage(items, msg("8"));
    items = insertMessage(items, msg("10", "edited"));
    expect(items.map((m) => m.id)).toEqual(["8", "9", "10"]);
    expect(items[2]?.content).toBe("edited");
  });
});

describe("chat store", () => {
  beforeEach(() => useChat.getState().reset());

  it("applies READY and selects the first channel of a guild", () => {
    const { apply, select } = useChat.getState();
    apply({
      t: "READY",
      d: { user, guilds: [guild], dm_channels: [], heartbeat_interval_ms: 30000 },
    });
    select("100");
    expect(useChat.getState().selection).toEqual({ guildId: "100", channelId: "11" });
  });

  it("only tracks live messages for loaded channels", () => {
    const { apply, setLoading, prependHistory } = useChat.getState();
    apply({ t: "MESSAGE_CREATE", d: msg("5") });
    expect(useChat.getState().messages["10"]).toBeUndefined();

    setLoading("10", true);
    prependHistory("10", [msg("4")], false);
    apply({ t: "MESSAGE_CREATE", d: msg("5") });
    apply({ t: "MESSAGE_DELETE", d: { id: "4", channel_id: "10" } });
    expect(useChat.getState().messages["10"]?.items.map((m) => m.id)).toEqual(["5"]);
  });

  it("leaves the guild view when the guild is deleted", () => {
    const { apply, select } = useChat.getState();
    apply({ t: "GUILD_CREATE", d: guild });
    select("100");
    apply({ t: "GUILD_DELETE", d: { id: "100" } });
    expect(useChat.getState().selection.guildId).toBe("@me");
    expect(useChat.getState().guildOrder).toEqual([]);
  });
});
