import { describe, expect, it } from "vitest";

import type { GuildDetail } from "../api/types";
import { keyOf, useChat } from "./chat";
import { reloadGuild } from "./session";

const HOME = "home.example";

const detail = (channels: string[]): GuildDetail => ({
  id: "100",
  name: "G",
  owner_id: "1",
  created_at: "2026-01-01T00:00:00Z",
  roles: [],
  my_permissions: "0",
  channels: channels.map((id, position) => ({
    id,
    kind: "text",
    guild_id: "100",
    name: id,
    topic: null,
    position,
  })),
});

describe("reloadGuild", () => {
  it("keeps the newest answer when an older one arrives late", async () => {
    const answers: ((g: GuildDetail) => void)[] = [];
    const api = {
      getGuild: () => new Promise<GuildDetail>((resolve) => answers.push(resolve)),
    };
    useChat.getState().upsertGuild(detail(["11"]), HOME);
    const older = reloadGuild(api, HOME, "100");
    const newer = reloadGuild(api, HOME, "100");
    answers[1]!(detail(["11"]));
    await newer;
    answers[0]!(detail(["11", "12"]));
    await older;
    const channels = useChat.getState().guilds[keyOf(HOME, "100")]!.channels.map((c) => c.id);
    expect(channels).toEqual(["11"]);
  });

  it("doesn't bring back a guild left while the answer was on its way", async () => {
    let answer: (g: GuildDetail) => void = () => {};
    const api = { getGuild: () => new Promise<GuildDetail>((resolve) => (answer = resolve)) };
    useChat.getState().upsertGuild(detail(["11"]), HOME);
    const pending = reloadGuild(api, HOME, "100");
    useChat.getState().apply({ t: "GUILD_DELETE", d: { id: "100" } }, HOME);
    answer(detail(["11", "12"]));
    await pending;
    expect(useChat.getState().guilds[keyOf(HOME, "100")]).toBeUndefined();
  });
});
