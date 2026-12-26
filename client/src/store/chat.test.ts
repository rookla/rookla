import { beforeEach, describe, expect, it } from "vitest";

import type { GuildDetail, Message, ServerEvent } from "../api/types";
import { channelPrefs, insertMessage, keyOf, selectedServer, serverOf, unreadView, useChat } from "./chat";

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

  it("counts only selections that name a channel (one-pane layout)", () => {
    const { apply, select } = useChat.getState();
    apply(ready([guild()]));
    select(keyOf(HOME, "100"));
    expect(useChat.getState().opened).toBe(0);
    select(keyOf(HOME, "100"), keyOf(HOME, "11"));
    expect(useChat.getState().opened).toBe(1);
    select("@me", null);
    expect(useChat.getState().opened).toBe(1);
  });

  it("opens the first text channel in sidebar order", () => {
    const { apply, select } = useChat.getState();
    const g = guild();
    g.categories = [{ id: "50", guild_id: "100", name: "C", position: 0 }];
    // `a` sits in a category, so the uncategorized `b` comes first.
    g.channels[1] = { ...g.channels[1]!, category_id: "50" };
    apply(ready([g]));
    select(keyOf(HOME, "100"));
    expect(useChat.getState().selection.channelId).toBe(keyOf(HOME, "12"));
  });

  it("applies category updates and icon changes", () => {
    const { apply } = useChat.getState();
    apply(ready([guild()]));
    const key = keyOf(HOME, "100");
    expect(useChat.getState().guilds[key]?.categories).toEqual([]);
    const categories = [
      { id: "61", guild_id: "100", name: "Two", position: 1 },
      { id: "60", guild_id: "100", name: "One", position: 0 },
    ];
    apply({ t: "CATEGORIES_UPDATE", d: { guild_id: "100", categories } });
    expect(useChat.getState().guilds[key]?.categories.map((c) => c.id)).toEqual(["60", "61"]);

    const base = { id: "100", name: "G", owner_id: "1", created_at: "2026-01-01T00:00:00Z" };
    apply({ t: "GUILD_UPDATE", d: { ...base, icon: "0123456789abcdef" } });
    expect(useChat.getState().guilds[key]?.icon).toBe("0123456789abcdef");
    apply({ t: "GUILD_UPDATE", d: base });
    expect(useChat.getState().guilds[key]?.icon).toBeNull();
    apply({ t: "GUILD_UPDATE", d: { ...base, public: true, system_channel_id: "7" } });
    expect(useChat.getState().guilds[key]?.public).toBe(true);
    apply({ t: "GUILD_UPDATE", d: base });
    expect(useChat.getState().guilds[key]?.public).toBe(false);
    expect(useChat.getState().guilds[key]?.system_channel_id).toBeNull();
    // Other fields survive.
    expect(useChat.getState().guilds[key]?.categories).toHaveLength(2);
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

  it("marks a deleted attachment as gone", () => {
    const { apply, setLoading, prependHistory } = useChat.getState();
    const file = (id: string) => ({ id, filename: `${id}.png`, size: 3, content_type: "image/png", thumbnail: true });
    setLoading(keyOf(HOME, "10"), true);
    prependHistory(keyOf(HOME, "10"), [{ ...msg("4"), attachments: [file("7"), file("8")] }], false);
    apply({ t: "ATTACHMENT_DELETE", d: { id: "7", channel_id: "10", message_id: "4" } });
    const [m] = useChat.getState().messages[keyOf(HOME, "10")]!.items;
    expect(m?.attachments?.map((a) => [a.id, !!a.expired, !!a.thumbnail])).toEqual([
      ["7", true, false],
      ["8", false, true],
    ]);
  });

  it("leaves the guild view when the guild is deleted", () => {
    const { apply, select } = useChat.getState();
    apply({ t: "GUILD_CREATE", d: guild() });
    select(keyOf(HOME, "100"));
    apply({ t: "GUILD_DELETE", d: { id: "100" } });
    expect(useChat.getState().selection.guildId).toBe("@me");
    expect(useChat.getState().guildOrder).toEqual([]);
  });

  it("doesn't count our own join twice", () => {
    const { apply } = useChat.getState();
    apply(ready([]));
    // The snapshot already counts us; MEMBER_ADD for us follows it.
    apply({ t: "GUILD_CREATE", d: { ...guild(), member_count: 2 } });
    const member = (u: typeof user) => ({ user: u, roles: [], joined_at: "2026-01-01T00:00:00Z" });
    apply({ t: "MEMBER_ADD", d: { guild_id: "100", member: member(user) } });
    expect(useChat.getState().guilds[keyOf(HOME, "100")]?.member_count).toBe(2);
    const other = { id: "2", handle: "@b:home.example", display_name: "B" };
    apply({ t: "MEMBER_ADD", d: { guild_id: "100", member: member(other) } });
    expect(useChat.getState().guilds[keyOf(HOME, "100")]?.member_count).toBe(3);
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

  it("removes a closed DM and brings it back", () => {
    const { apply, select } = useChat.getState();
    const dm = { id: "50", kind: "dm" as const, guild_id: null, name: null, topic: null, position: 0, recipients: [user] };
    apply(ready([guild()]));
    apply({ t: "CHANNEL_CREATE", d: dm }, REMOTE);
    const key = keyOf(REMOTE, "50");
    select("@me", key);
    useChat.getState().setLoading(key, true);
    expect(useChat.getState().messages[key]).toBeDefined();
    apply({ t: "CHANNEL_DELETE", d: { id: "50", guild_id: null } }, REMOTE);
    let s = useChat.getState();
    expect(s.dms[key]).toBeUndefined();
    expect(s.messages[key]).toBeUndefined();
    expect(s.selection).toEqual({ guildId: "@me", channelId: null });
    // The guild channel with the same id on the home server is untouched.
    expect(s.guilds[keyOf(HOME, "100")]?.channels).toHaveLength(2);
    apply({ t: "CHANNEL_CREATE", d: dm }, REMOTE);
    s = useChat.getState();
    expect(s.dms[key]?.id).toBe("50");
  });

  it("records remote DM announcements once", () => {
    const { apply } = useChat.getState();
    const link = { server: REMOTE, channel_id: "5", with: "@b:remote.example:8443", with_display_name: "B" };
    apply({ t: "REMOTE_DM_CREATE", d: link });
    apply({ t: "REMOTE_DM_CREATE", d: link });
    expect(useChat.getState().remoteDms).toEqual([link]);
  });
});

describe("roles", () => {
  it("moves the others up when a role is created", () => {
    useChat.getState().reset();
    useChat.getState().setHomeServer(HOME);
    const role = (id: string, position: number) => ({ id, guild_id: "100", name: id, permissions: "0", position, mentionable: false, color: 0 });
    useChat.getState().apply(ready([{ ...guild(), roles: [role("100", 0), role("1", 1), role("2", 2)] }]));
    const created: ServerEvent = { t: "ROLE_CREATE", d: role("3", 1) };
    const positions = () =>
      Object.fromEntries(useChat.getState().guilds[keyOf(HOME, "100")]!.roles.map((r) => [r.id, r.position]));
    useChat.getState().apply(created);
    expect(positions()).toEqual({ "100": 0, "3": 1, "1": 2, "2": 3 });
    // Known already (from READY): nothing moves.
    useChat.getState().apply(created);
    expect(positions()).toEqual({ "100": 0, "3": 1, "1": 2, "2": 3 });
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

  it("tracks DM call declines until the call ends", () => {
    const dm = { id: "50", kind: "dm" as const, guild_id: null, name: null, topic: null, position: 0 };
    const s = () => useChat.getState();
    s().apply({ t: "READY", d: { user, guilds: [], dm_channels: [dm], voice_available: true, heartbeat_interval_ms: 1 } });
    expect(s().voiceAvailable[HOME]).toBe(true);
    const key = keyOf(HOME, "50");
    const caller = { ...user, id: "2" };
    const vs = { guild_id: null, channel_id: "50", user: caller, server_muted: false, joined_at: "2026-01-01T00:00:00Z" };

    // A decline without a call is stale and ignored.
    s().apply({ t: "CALL_DECLINE", d: { channel_id: "50", user_id: "1" } });
    expect(s().callDeclines[key]).toBeUndefined();

    s().apply({ t: "VOICE_STATE_UPDATE", d: vs });
    s().apply({ t: "CALL_DECLINE", d: { channel_id: "50", user_id: "1" } });
    s().apply({ t: "CALL_DECLINE", d: { channel_id: "50", user_id: "1" } });
    expect(s().callDeclines[key]).toEqual(["1"]);

    // The next call rings again.
    s().apply({ t: "VOICE_STATE_REMOVE", d: { guild_id: null, channel_id: "50", user_id: "2" } });
    expect(s().callDeclines[key]).toBeUndefined();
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
    expect(read("11")).toEqual({ lastMessageId: "7", lastReadId: "5", mentions: 1, mentionIds: ["7"] });
    apply(from(other, "8", "50"));
    apply(from(other, "9", "50"));
    expect(read("50")?.mentions).toBe(2);
  });

  it("clears on ack and on own messages", () => {
    const { apply } = useChat.getState();
    apply(from(other, "6", "11", "<@1>"));
    apply(from(other, "7", "11", "<@1>"));
    apply({ t: "MESSAGE_ACK", d: { channel_id: "11", message_id: "6" } });
    expect(read("11")).toEqual({ lastMessageId: "7", lastReadId: "6", mentions: 1, mentionIds: ["7"] });
    apply({ t: "MESSAGE_ACK", d: { channel_id: "11", message_id: "7" } });
    expect(read("11")?.mentions).toBe(0);
    apply(from(other, "8", "50"));
    apply(from(user, "9", "50"));
    expect(read("50")).toEqual({ lastMessageId: "9", lastReadId: "9", mentions: 0, mentionIds: [] });
    // Acks never move back.
    apply({ t: "MESSAGE_ACK", d: { channel_id: "50", message_id: "8" } });
    expect(read("50")?.lastReadId).toBe("9");
  });

  it("follows edits and deletions", () => {
    const { apply } = useChat.getState();
    const edit = (id: string, content: string): ServerEvent => ({
      t: "MESSAGE_UPDATE",
      d: { ...msg(id, content), author: other, channel_id: "11", edited_at: "2026-01-02T00:00:00Z" },
    });
    apply(from(other, "6", "11", "<@1>"));
    apply(from(other, "7", "11", "hello"));
    apply(edit("7", "hello <@1>"));
    expect(read("11")?.mentions).toBe(2);
    apply(edit("6", "never mind"));
    expect(read("11")?.mentionIds).toEqual(["7"]);
    apply({ t: "MESSAGE_DELETE", d: { id: "7", channel_id: "11" } });
    expect(read("11")?.mentions).toBe(0);
    // Read already: an edit doesn't count.
    apply(edit("5", "<@1>"));
    expect(read("11")?.mentions).toBe(0);
    apply(from(other, "8", "50"));
    apply({ t: "MESSAGE_DELETE", d: { id: "8", channel_id: "50" } });
    expect(read("50")?.mentions).toBe(0);
  });
});

describe("mention kinds and notification settings", () => {
  const other = { id: "2", handle: "@b:home.example", display_name: "B" };
  const create = (id: string, extra: Partial<Message> = {}): ServerEvent => ({
    t: "MESSAGE_CREATE",
    d: { ...msg(id, "x"), author: other, channel_id: "11", ...extra },
  });

  beforeEach(() => {
    useChat.getState().reset();
    useChat.getState().setHomeServer(HOME);
    useChat.getState().apply({
      t: "READY",
      d: {
        user,
        guilds: [{ ...guild(), my_roles: ["70"] }],
        dm_channels: [],
        read_states: [{ channel_id: "11", last_message_id: "5", last_read_id: "5", mention_count: 0 }],
        notification_settings: [{ target_id: "12", level: "nothing", muted: true }],
        heartbeat_interval_ms: 30000,
      },
    });
  });

  const view = (id: string) => unreadView(useChat.getState(), keyOf(HOME, id));

  it("counts @everyone, @here and my roles", () => {
    const { apply } = useChat.getState();
    apply(create("6", { mention_everyone: true }));
    apply(create("7", { mention_here: true }));
    apply(create("8", { mention_roles: ["70"] }));
    apply(create("9", { mention_roles: ["71"] }));
    expect(view("11")).toEqual({ unread: true, mentions: 3 });
  });

  it("ignores encrypted edits", () => {
    const enc = { kind: "application" as const, data: "x", device_id: "1", epoch: 1 };
    useChat.getState().apply(create("6", { encrypted: { ...enc, edit: true } }));
    expect(view("11").unread).toBe(false);
    useChat.getState().apply(create("7", { encrypted: enc }));
    expect(view("11").unread).toBe(true);
  });

  it("applies levels and muting", () => {
    const s = () => useChat.getState();
    expect(channelPrefs(s(), keyOf(HOME, "11"))).toEqual({ level: "mentions", muted: false });
    expect(channelPrefs(s(), keyOf(HOME, "12"))).toEqual({ level: "nothing", muted: true });
    s().apply({ t: "NOTIFICATION_SETTING_UPDATE", d: { target_id: "100", level: "all", muted: true } });
    expect(channelPrefs(s(), keyOf(HOME, "11"))).toEqual({ level: "all", muted: true });
    s().apply(create("6", { content: "<@1>" }));
    // Muted: not bold, but the mention still counts.
    expect(view("11")).toEqual({ unread: false, mentions: 1 });
    s().apply({ t: "NOTIFICATION_SETTING_UPDATE", d: { target_id: "100", level: null, muted: false } });
    expect(s().notificationSettings[keyOf(HOME, "100")]).toBeUndefined();
    expect(view("11")).toEqual({ unread: true, mentions: 1 });
  });

  it("adds mentions found by decrypting once", () => {
    const s = () => useChat.getState();
    s().addMention(keyOf(HOME, "11"), "4");
    expect(view("11").mentions).toBe(0);
    s().addMention(keyOf(HOME, "11"), "6");
    expect(view("11")).toEqual({ unread: true, mentions: 1 });
  });
});

describe("profile updates", () => {
  beforeEach(() => {
    useChat.getState().reset();
    useChat.getState().setHomeServer(HOME);
  });

  it("replaces a user everywhere on that server only", () => {
    const s = useChat.getState();
    s.apply(ready([guild()]), HOME);
    s.apply(ready([guild()]), REMOTE);
    const member = { user, roles: [], joined_at: "2026-01-01T00:00:00Z" };
    s.setMembers(keyOf(HOME, "100"), [member]);
    s.setMembers(keyOf(REMOTE, "100"), [member]);
    useChat.setState({ messages: { [keyOf(HOME, "10")]: { items: [msg("5")], hasMore: false, loading: false } } });

    const renamed = { ...user, display_name: "Ada", avatar: "0123456789abcdef" };
    s.apply({ t: "USER_UPDATE", d: renamed }, HOME);
    const after = useChat.getState();
    expect(after.members[keyOf(HOME, "100")]?.[0]?.user.display_name).toBe("Ada");
    expect(after.members[keyOf(REMOTE, "100")]?.[0]?.user.display_name).toBe("A");
    expect(after.messages[keyOf(HOME, "10")]?.items[0]?.author.avatar).toBe("0123456789abcdef");
    expect(after.me?.display_name).toBe("Ada");
    expect(after.meByServer[REMOTE]?.display_name).toBe("A");
  });
});

describe("channels that disappear", () => {
  const other = { id: "2", handle: "@b:home.example", display_name: "B" };
  const k = (id: string) => keyOf(HOME, id);

  beforeEach(() => {
    useChat.getState().reset();
    useChat.getState().setHomeServer(HOME);
    useChat.getState().apply({
      t: "READY",
      d: {
        user,
        guilds: [guild()],
        dm_channels: [],
        read_states: [{ channel_id: "12", last_message_id: "5", last_read_id: "5", mention_count: 0 }],
        heartbeat_interval_ms: 30000,
      },
    });
    const { select, setLoading, prependHistory, apply } = useChat.getState();
    select(k("100"), k("12"));
    setLoading(k("12"), true);
    prependHistory(k("12"), [{ ...msg("4"), channel_id: "12" }], false);
    apply({ t: "MESSAGE_CREATE", d: { ...msg("6", "hi <@1>"), author: other, channel_id: "12" } });
  });

  const expectGone = () => {
    const s = useChat.getState();
    expect(s.selection).toEqual({ guildId: k("100"), channelId: k("11") });
    expect(s.messages[k("12")]).toBeUndefined();
    expect(s.readStates[k("12")]).toBeUndefined();
  };

  it("drops history, mentions and selection when a guild refresh hides a channel", () => {
    expect(useChat.getState().readStates[k("12")]?.mentions).toBe(1);
    const g = guild();
    useChat.getState().upsertGuild({ ...g, channels: g.channels.filter((c) => c.id !== "12") }, HOME);
    expectGone();
  });

  it("drops loaded history when READ_HISTORY goes, keeping the channel", () => {
    const g = { ...guild(), my_permissions: "65535" };
    const { upsertGuild, setLoading, prependHistory } = useChat.getState();
    // Gaining READ_HISTORY reloads the history.
    upsertGuild(g, HOME);
    expect(useChat.getState().messages[k("12")]).toBeUndefined();
    setLoading(k("12"), true);
    prependHistory(k("12"), [{ ...msg("4"), channel_id: "12" }], false);
    upsertGuild(g, HOME);
    expect(useChat.getState().messages[k("12")]?.items).toHaveLength(1);

    const noHistory = (65535n & ~4n).toString();
    upsertGuild({ ...g, channels: g.channels.map((c) => (c.id === "12" ? { ...c, my_permissions: noHistory } : c)) }, HOME);
    const s = useChat.getState();
    expect(s.messages[k("12")]).toBeUndefined();
    expect(s.selection).toEqual({ guildId: k("100"), channelId: k("12") });
    expect(s.readStates[k("12")]?.mentions).toBe(1);
  });

  it("does the same on CHANNEL_DELETE", () => {
    useChat.getState().apply({ t: "CHANNEL_DELETE", d: { id: "12", guild_id: "100" } });
    expectGone();
  });

  it("moves the selection to a remaining channel on reconnect", () => {
    const g = guild();
    useChat.getState().apply(ready([{ ...g, channels: g.channels.filter((c) => c.id !== "12") }]));
    expect(useChat.getState().selection).toEqual({ guildId: k("100"), channelId: k("11") });
  });

  it("doesn't bring back history for a channel removed while loading", () => {
    const { setLoading, prependHistory } = useChat.getState();
    setLoading(k("11"), true);
    useChat.getState().apply({ t: "CHANNEL_DELETE", d: { id: "11", guild_id: "100" } });
    prependHistory(k("11"), [{ ...msg("3"), channel_id: "11" }], false);
    expect(useChat.getState().messages[k("11")]).toBeUndefined();
  });

  it("drops a page requested before READ_HISTORY went once the channel shows live messages", () => {
    const g = { ...guild(), my_permissions: "65535" };
    const { upsertGuild, setLoading, prependHistory } = useChat.getState();
    upsertGuild(g, HOME);
    const request = setLoading(k("12"), true);
    const noHistory = (65535n & ~4n).toString();
    upsertGuild({ ...g, channels: g.channels.map((c) => (c.id === "12" ? { ...c, my_permissions: noHistory } : c)) }, HOME);
    // The open channel starts over with live messages only (as ChatView does).
    useChat.getState().setLoading(k("12"), false);
    useChat.getState().prependHistory(k("12"), [], false);
    prependHistory(k("12"), [{ ...msg("4"), channel_id: "12" }], true, undefined, request);
    expect(useChat.getState().messages[k("12")]?.items).toEqual([]);
  });
});

describe("history pages", () => {
  const k = keyOf(HOME, "10");
  const edited = (id: string, content: string, at: string): Message => ({ ...msg(id, content), edited_at: at });

  beforeEach(() => {
    useChat.getState().reset();
    useChat.getState().setHomeServer(HOME);
    useChat.getState().apply(ready([]));
  });

  it("keeps a live edit that overtook an older page", () => {
    const { setLoading, prependHistory, apply } = useChat.getState();
    setLoading(k, true);
    prependHistory(k, [msg("4")], true);
    apply({ t: "MESSAGE_UPDATE", d: edited("4", "new", "2026-01-02T00:00:00Z") });
    // A page requested before the edit arrives late.
    prependHistory(k, [msg("4", "old"), msg("3")], false);
    const items = useChat.getState().messages[k]!.items;
    expect(items.map((m) => [m.id, m.content])).toEqual([
      ["3", "3"],
      ["4", "new"],
    ]);
    // A newer revision from the server still replaces it.
    prependHistory(k, [edited("4", "newer", "2026-01-03T00:00:00Z")], false);
    expect(useChat.getState().messages[k]!.items[1]?.content).toBe("newer");
  });

  it("doesn't bring back a message deleted live", () => {
    const { setLoading, prependHistory, apply } = useChat.getState();
    setLoading(k, true);
    prependHistory(k, [msg("4")], true);
    apply({ t: "MESSAGE_DELETE", d: { id: "4", channel_id: "10" } });
    prependHistory(k, [msg("4"), msg("3")], false);
    expect(useChat.getState().messages[k]!.items.map((m) => m.id)).toEqual(["3"]);
  });

  it("drops a page requested before a reconnect", () => {
    const { setLoading } = useChat.getState();
    const generation = useChat.getState().generations[HOME] ?? 0;
    setLoading(k, true);
    useChat.getState().apply(ready([]));
    useChat.getState().setLoading(k, true);
    useChat.getState().prependHistory(k, [msg("4", "stale")], false, generation);
    expect(useChat.getState().messages[k]!.items).toEqual([]);
    useChat.getState().historyFailed(k, generation);
    expect(useChat.getState().messages[k]!.loading).toBe(true);
  });

  it("marks a failed load so the channel loads again", () => {
    const { setLoading, historyFailed } = useChat.getState();
    const generation = useChat.getState().generations[HOME] ?? 0;
    setLoading(k, true);
    historyFailed(k, generation);
    expect(useChat.getState().messages[k]).toMatchObject({ items: [], loading: false, failed: true });
    useChat.getState().setLoading(k, true);
    useChat.getState().prependHistory(k, [msg("4")], false, generation);
    expect(useChat.getState().messages[k]?.failed).toBe(false);
  });
});

describe("messages that arrive out of order", () => {
  const key = keyOf(HOME, "11");
  const at = (id: string, content = id, edited: string | null = null): Message => ({ ...msg(id, content), channel_id: "11", edited_at: edited });
  const shown = () => useChat.getState().messages[key]!.items.map((m) => [m.id, m.content]);

  beforeEach(() => {
    useChat.getState().reset();
    useChat.getState().setHomeServer(HOME);
    useChat.getState().apply(ready([guild()]));
    useChat.getState().setLoading(key, true);
    useChat.getState().prependHistory(key, [at("20")], true);
  });

  it("don't bring a deleted message back", () => {
    useChat.getState().apply({ t: "MESSAGE_DELETE", d: { id: "20", channel_id: "11" } });
    useChat.getState().upsertMessage(at("20", "edited"), HOME);
    expect(shown()).toEqual([]);
  });

  it("don't leave a gap before an edited older message", () => {
    const edit: ServerEvent = { t: "MESSAGE_UPDATE", d: at("5", "new", "2026-01-02T00:00:00Z") };
    useChat.getState().apply(edit);
    expect(shown()).toEqual([["20", "20"]]);
    // While its page is on the way, the edit isn't lost.
    useChat.getState().setLoading(key, true);
    useChat.getState().apply(edit);
    useChat.getState().prependHistory(key, [at("4"), at("5", "old")], false);
    expect(shown()).toEqual([["4", "4"], ["5", "new"], ["20", "20"]]);
  });
});
