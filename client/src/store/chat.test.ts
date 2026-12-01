import { beforeEach, describe, expect, it } from "vitest";

import type { GuildDetail, Message, ServerEvent } from "../api/types";
import { insertMessage, keyOf, selectedServer, serverOf, useChat } from "./chat";

const HOME = "home.example";
const REMOTE = "remote.example:8443";

const user = { id: "1", handle: "@a:home.example", display_name: "A" };
const msg = (id: string, content = id): Message => ({
  id,
  channel_id: "10",
  author: user,
  content,
  created_at: "2026-01-01T00:00:00Z",
  edited_at: null,
});

const guild = (id = "100"): GuildDetail => ({
  id,
  name: "G",
  owner_id: "1",
  created_at: "2026-01-01T00:00:00Z",
  roles: [],
  my_permissions: "0",
  channels: [
    { id: "12", kind: "text", guild_id: id, name: "b", topic: null, position: 1 },
    { id: "11", kind: "text", guild_id: id, name: "a", topic: null, position: 0 },
  ],
});

const ready = (guilds: GuildDetail[]): ServerEvent => ({
  t: "READY",
  d: { user, guilds, dm_channels: [], heartbeat_interval_ms: 30000 },
});

describe("keys", () => {
  it("round-trips servers with ports", () => {
    const key = keyOf(REMOTE, "42");
    expect(serverOf(key)).toBe(REMOTE);
  });
});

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
  beforeEach(() => {
    useChat.getState().reset();
    useChat.getState().setHomeServer(HOME);
  });

  it("applies READY and selects the first channel of a guild", () => {
    const { apply, select } = useChat.getState();
    apply(ready([guild()]));
    select(keyOf(HOME, "100"));
    expect(useChat.getState().selection).toEqual({
      guildId: keyOf(HOME, "100"),
      channelId: keyOf(HOME, "11"),
    });
    expect(useChat.getState().me).toEqual(user);
  });

  it("only tracks live messages for loaded channels", () => {
    const { apply, setLoading, prependHistory } = useChat.getState();
    apply({ t: "MESSAGE_CREATE", d: msg("5") });
    expect(useChat.getState().messages[keyOf(HOME, "10")]).toBeUndefined();

    setLoading(keyOf(HOME, "10"), true);
    prependHistory(keyOf(HOME, "10"), [msg("4")], false);
    apply({ t: "MESSAGE_CREATE", d: msg("5") });
    apply({ t: "MESSAGE_DELETE", d: { id: "4", channel_id: "10" } });
    expect(useChat.getState().messages[keyOf(HOME, "10")]?.items.map((m) => m.id)).toEqual(["5"]);
  });

  it("leaves the guild view when the guild is deleted", () => {
    const { apply, select } = useChat.getState();
    apply({ t: "GUILD_CREATE", d: guild() });
    select(keyOf(HOME, "100"));
    apply({ t: "GUILD_DELETE", d: { id: "100" } });
    expect(useChat.getState().selection.guildId).toBe("@me");
    expect(useChat.getState().guildOrder).toEqual([]);
  });

  it("keeps guilds with the same id on different servers apart", () => {
    const { apply, select } = useChat.getState();
    apply(ready([guild("100")]));
    apply(ready([guild("100")]), REMOTE);
    expect(useChat.getState().guildOrder).toEqual([keyOf(HOME, "100"), keyOf(REMOTE, "100")]);

    // A message on the remote server does not land in the home channel.
    const { setLoading } = useChat.getState();
    setLoading(keyOf(HOME, "10"), false);
    setLoading(keyOf(REMOTE, "10"), false);
    apply({ t: "MESSAGE_CREATE", d: msg("7") }, REMOTE);
    expect(useChat.getState().messages[keyOf(HOME, "10")]?.items).toEqual([]);
    expect(useChat.getState().messages[keyOf(REMOTE, "10")]?.items.map((m) => m.id)).toEqual(["7"]);

    // A remote READY only replaces that server's data; me stays the home user.
    select(keyOf(REMOTE, "100"));
    expect(selectedServer(useChat.getState())).toBe(REMOTE);
    apply(ready([]), REMOTE);
    expect(useChat.getState().guildOrder).toEqual([keyOf(HOME, "100")]);
    expect(useChat.getState().selection.guildId).toBe("@me");
  });

  it("forgets a server completely", () => {
    const { apply, dropServer } = useChat.getState();
    apply(ready([guild()]));
    apply(ready([guild("200")]), REMOTE);
    dropServer(REMOTE);
    expect(Object.keys(useChat.getState().guilds)).toEqual([keyOf(HOME, "100")]);
    expect(useChat.getState().meByServer[REMOTE]).toBeUndefined();
  });

  it("records remote DM announcements once", () => {
    const { apply } = useChat.getState();
    const link = { server: REMOTE, channel_id: "5", with: "@b:remote.example:8443", with_display_name: "B" };
    apply({ t: "REMOTE_DM_CREATE", d: link });
    apply({ t: "REMOTE_DM_CREATE", d: link });
    expect(useChat.getState().remoteDms).toEqual([link]);
  });
});

describe("voice states", () => {
  beforeEach(() => {
    useChat.getState().reset();
    useChat.getState().setHomeServer(HOME);
  });

  it("tracks joins and leaves per guild", () => {
    const g = guild();
    g.channels.push({ id: "13", kind: "voice", guild_id: "100", name: "talk", topic: null, position: -1 });
    useChat.getState().apply(ready([g]));
    const vs = { guild_id: "100", channel_id: "13", user, server_muted: false, joined_at: "2026-01-01T00:00:00Z" };
    const s = () => useChat.getState();
    const key = keyOf(HOME, "100");

    s().apply({ t: "VOICE_STATE_UPDATE", d: vs });
    s().apply({ t: "VOICE_STATE_UPDATE", d: { ...vs, server_muted: true } });
    expect(s().guilds[key]?.voice_states).toEqual([{ ...vs, server_muted: true }]);

    s().apply({ t: "VOICE_STATE_REMOVE", d: { guild_id: "100", channel_id: "13", user_id: "1" } });
    expect(s().guilds[key]?.voice_states).toEqual([]);
  });

  it("opens a text channel first even if a voice channel sorts first", () => {
    const g = guild();
    g.channels.push({ id: "13", kind: "voice", guild_id: "100", name: "talk", topic: null, position: -1 });
    useChat.getState().apply(ready([g]));
    useChat.getState().select(keyOf(HOME, "100"));
    expect(useChat.getState().selection.channelId).toBe(keyOf(HOME, "11"));
  });
});

describe("privacy", () => {
  beforeEach(() => {
    useChat.getState().reset();
    useChat.getState().setHomeServer(HOME);
  });

  it("takes privacy settings only from the home server", () => {
    const privacy = { dm_policy: "nobody" as const, blocked: ["@x:remote.example:8443"] };
    useChat.getState().apply({ t: "PRIVACY_UPDATE", d: privacy }, REMOTE);
    expect(useChat.getState().privacy).toBeNull();
    useChat.getState().apply({ t: "PRIVACY_UPDATE", d: privacy }, HOME);
    expect(useChat.getState().privacy).toEqual(privacy);

    // A home READY replaces them; a remote READY leaves them alone.
    const r = ready([]);
    if (r.t === "READY") r.d.privacy = { dm_policy: "everyone", blocked: [] };
    useChat.getState().apply(r, REMOTE);
    expect(useChat.getState().privacy).toEqual(privacy);
    useChat.getState().apply(r, HOME);
    expect(useChat.getState().privacy?.dm_policy).toBe("everyone");
  });
});

describe("read states", () => {
  const dmChannel = { id: "50", kind: "dm" as const, guild_id: null, name: null, topic: null, position: 0 };
  const other = { id: "2", handle: "@b:home.example", display_name: "B" };
  const from = (author: typeof user, id: string, channel: string, content = "x"): ServerEvent => ({
    t: "MESSAGE_CREATE",
    d: { ...msg(id, content), author, channel_id: channel },
  });

  beforeEach(() => {
    useChat.getState().reset();
    useChat.getState().setHomeServer(HOME);
    useChat.getState().apply({
      t: "READY",
      d: {
        user,
        guilds: [guild()],
        dm_channels: [dmChannel],
        read_states: [{ channel_id: "11", last_message_id: "5", last_read_id: "5", mention_count: 0 }],
        heartbeat_interval_ms: 30000,
      },
    });
  });

  const read = (id: string) => useChat.getState().readStates[keyOf(HOME, id)];

  it("counts mentions in guilds and every message in DMs", () => {
    const { apply } = useChat.getState();
    apply(from(other, "6", "11", "hello"));
    apply(from(other, "7", "11", "hi <@1>"));
    expect(read("11")).toEqual({ lastMessageId: "7", lastReadId: "5", mentions: 1 });
    apply(from(other, "8", "50"));
    apply(from(other, "9", "50"));
    expect(read("50")?.mentions).toBe(2);
  });

  it("clears on ack and on own messages", () => {
    const { apply } = useChat.getState();
    apply(from(other, "6", "11", "<@1>"));
    apply(from(other, "7", "11", "<@1>"));
    apply({ t: "MESSAGE_ACK", d: { channel_id: "11", message_id: "6" } });
    expect(read("11")).toEqual({ lastMessageId: "7", lastReadId: "6", mentions: 2 });
    apply({ t: "MESSAGE_ACK", d: { channel_id: "11", message_id: "7" } });
    expect(read("11")?.mentions).toBe(0);
    apply(from(other, "8", "50"));
    apply(from(user, "9", "50"));
    expect(read("50")).toEqual({ lastMessageId: "9", lastReadId: "9", mentions: 0 });
    // Acks never move back.
    apply({ t: "MESSAGE_ACK", d: { channel_id: "50", message_id: "8" } });
    expect(read("50")?.lastReadId).toBe("9");
  });
});
