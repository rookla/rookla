import { beforeEach, describe, expect, it, vi } from "vitest";

import { memberCursor, type ApiClient } from "../api/client";
import type { GuildDetail, Member } from "../api/types";
import { filterMembers } from "../components/MemberFilter";
import { keyOf, useChat } from "./chat";
import { ensureMembers, forgetMembers, isComplete, loadMembers, loadMoreMembers, MEMBER_PAGE, membersAfterReady, recordMemberEvent, showMembers } from "./members";
import { useSession } from "./session";

const SERVER = "big.example";
const KEY = keyOf(SERVER, "100");

const member = (id: string, name = `user${id}`): Member => ({
  user: { id, handle: `@${name}:${SERVER}`, display_name: name.toUpperCase() },
  roles: [],
  joined_at: "2026-01-01T00:00:00Z",
});

const guild = (count: number): GuildDetail => ({
  id: "100",
  name: "G",
  owner_id: "1",
  created_at: "2026-01-01T00:00:00Z",
  roles: [],
  my_permissions: "0",
  channels: [],
  member_count: count,
  presences: [{ user_id: "7", status: "online" }],
});

function fakeApi() {
  return {
    members: vi.fn(async () => [member("1"), member("2")]),
    memberPage: vi.fn(async (_g: string, after: string | undefined) =>
      after ? [member("3")] : Array.from({ length: MEMBER_PAGE }, (_, i) => member(String(1000 + i))),
    ),
    lookupMembers: vi.fn(async (_g: string, ids: string[]) => ids.filter((id) => id !== "404").map((id) => member(id))),
    searchMembers: vi.fn(async () => []),
  };
}

let api: ReturnType<typeof fakeApi>;

beforeEach(() => {
  forgetMembers(SERVER);
  useChat.getState().reset();
  api = fakeApi();
  useSession.setState({ clients: { [SERVER]: api as unknown as ApiClient } });
});

describe("member lists", () => {
  it("loads small guilds completely", async () => {
    useChat.getState().upsertGuild(guild(2), SERVER);
    await loadMembers(KEY);
    expect(useChat.getState().members[KEY]).toHaveLength(2);
    expect(isComplete(KEY)).toBe(true);
    expect(api.memberPage).not.toHaveBeenCalled();
    // Complete lists never need lookups.
    await ensureMembers(KEY, ["99"]);
    expect(api.lookupMembers).not.toHaveBeenCalled();
  });

  it("applies changes that arrive while loading", async () => {
    useChat.getState().upsertGuild(guild(3), SERVER);
    api.members.mockImplementationOnce(async () => {
      const d = { guild_id: "100" };
      recordMemberEvent(SERVER, { t: "MEMBER_ADD", d: { ...d, member: member("9") } });
      recordMemberEvent(SERVER, { t: "MEMBER_REMOVE", d: { ...d, user_id: "1" } });
      recordMemberEvent(SERVER, { t: "USER_UPDATE", d: { ...member("2").user, display_name: "New" } });
      return [member("1"), member("2")];
    });
    await loadMembers(KEY);
    expect(useChat.getState().members[KEY]!.map((m) => [m.user.id, m.user.display_name])).toEqual([
      ["2", "New"],
      ["9", "USER9"],
    ]);
  });

  it("reloads shown lists after a reconnect and forgets the others", async () => {
    useChat.getState().upsertGuild(guild(2), SERVER);
    await loadMembers(KEY);
    const hide = showMembers(KEY);
    api.members.mockResolvedValueOnce([member("5")]);
    membersAfterReady(SERVER);
    // The old list stays until the new one is there.
    expect(useChat.getState().members[KEY]).toHaveLength(2);
    await vi.waitFor(() => expect(useChat.getState().members[KEY]!.map((m) => m.user.id)).toEqual(["5"]));
    hide();
    membersAfterReady(SERVER);
    expect(useChat.getState().members[KEY]).toBeUndefined();
    expect(isComplete(KEY)).toBe(false);
  });

  it("repeats a first load that was running during a reconnect", async () => {
    useChat.getState().upsertGuild(guild(2), SERVER);
    let answer: (list: Member[]) => void = () => {};
    api.members.mockImplementationOnce(() => new Promise((resolve) => (answer = resolve)));
    const first = loadMembers(KEY);
    membersAfterReady(SERVER);
    answer([member("1")]);
    await first;
    await vi.waitFor(() => expect(useChat.getState().members[KEY]).toHaveLength(2));
    expect(api.members).toHaveBeenCalledTimes(2);
  });

  it("looks known members of large guilds up again after a reconnect", async () => {
    useChat.getState().upsertGuild(guild(5000), SERVER);
    await loadMembers(KEY);
    const hide = showMembers(KEY);
    api.lookupMembers.mockImplementation(async (_g: string, ids: string[]) =>
      ids.filter((id) => id !== "1000").map((id) => member(id, "again")),
    );
    membersAfterReady(SERVER);
    await vi.waitFor(() => {
      const list = useChat.getState().members[KEY]!;
      expect(list).toHaveLength(MEMBER_PAGE);
      expect(list.every((m) => m.user.display_name === "AGAIN")).toBe(true);
    });
    hide();
  });

  it("pages large guilds and looks up online members", async () => {
    useChat.getState().upsertGuild(guild(5000), SERVER);
    await loadMembers(KEY);
    expect(isComplete(KEY)).toBe(false);
    expect(api.members).not.toHaveBeenCalled();
    expect(api.lookupMembers).toHaveBeenCalledWith("100", ["7"]);
    expect(useChat.getState().members[KEY]).toHaveLength(MEMBER_PAGE + 1);
    await loadMoreMembers(KEY);
    expect(api.memberPage).toHaveBeenLastCalledWith("100", memberCursor(member(String(1000 + MEMBER_PAGE - 1))), MEMBER_PAGE);
    // The short page was the last one.
    await loadMoreMembers(KEY);
    expect(api.memberPage).toHaveBeenCalledTimes(2);
  });

  it("batches lookups and remembers non-members", async () => {
    useChat.getState().upsertGuild(guild(5000), SERVER);
    await Promise.all([ensureMembers(KEY, ["5", "6"]), ensureMembers(KEY, ["6", "404"])]);
    expect(api.lookupMembers).toHaveBeenCalledTimes(1);
    expect(api.lookupMembers.mock.calls[0]![1].sort()).toEqual(["404", "5", "6"]);
    expect(useChat.getState().members[KEY]?.map((m) => m.user.id).sort()).toEqual(["5", "6"]);
    // Known members and known non-members aren't asked for again.
    await ensureMembers(KEY, ["5", "404"]);
    expect(api.lookupMembers).toHaveBeenCalledTimes(1);
  });

  it("filters by display name or username prefix", () => {
    const list = [member("1", "anna"), member("2", "bert"), { ...member("3", "x"), user: { ...member("3", "x").user, display_name: "Annika" } }];
    expect(filterMembers(list, "an").map((m) => m.user.id)).toEqual(["1", "3"]);
    expect(filterMembers(list, " BE ").map((m) => m.user.id)).toEqual(["2"]);
    expect(filterMembers(list, "x").map((m) => m.user.id)).toEqual(["3"]);
    expect(filterMembers(list, "")).toHaveLength(3);
  });
});
