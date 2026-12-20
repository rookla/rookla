import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ApiClient } from "../api/client";
import type { Channel } from "../api/types";
import { keyOf, useChat } from "./chat";
import { callUser } from "./privacy";
import { useSession } from "./session";
import { useVoice } from "./voice";

const HOME = "home.example";
const REMOTE = "remote.example";
const dm = (id: string): Channel => ({ id, kind: "dm", guild_id: null, name: null, topic: null, position: 0 });
const client = (serverName: string, id: string) =>
  ({ serverName, openDm: vi.fn(() => Promise.resolve(dm(id))) }) as unknown as ApiClient;

const join = vi.fn(() => Promise.resolve());
const home = client(HOME, "10");
const remote = client(REMOTE, "20");

beforeEach(() => {
  join.mockClear();
  useChat.getState().reset();
  useChat.getState().setHomeServer(HOME);
  useSession.setState({ api: home, clients: { [HOME]: home, [REMOTE]: remote } });
  useVoice.setState({ join });
});

describe("callUser", () => {
  it("opens a new DM at home and joins its call", async () => {
    await callUser("@b:home.example");
    const key = keyOf(HOME, "10");
    expect(useChat.getState().selection.channelId).toBe(key);
    expect(join).toHaveBeenCalledWith(expect.objectContaining({ key }), "@me", home);
  });

  it("calls through the server that hosts the DM", async () => {
    useChat.setState({
      remoteDms: [{ server: REMOTE, channel_id: "20", with: "@c:remote.example", with_display_name: "C" }],
    });
    await callUser("@c:remote.example");
    expect(join).toHaveBeenCalledWith(expect.objectContaining({ key: keyOf(REMOTE, "20") }), "@me", remote);
  });
});
