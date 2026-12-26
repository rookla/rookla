import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ApiClient } from "../api/client";
import type { Channel } from "../api/types";
import { keyOf, useChat } from "./chat";
import { callUser, closeDm } from "./privacy";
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

describe("closeDm", () => {
  it("keeps a DM a new message brought back meanwhile", async () => {
    const key = keyOf(HOME, "10");
    const chat = useChat.getState();
    let during = () => {};
    const api = { ...home, closeDm: vi.fn(async () => during()) } as unknown as ApiClient;
    useSession.setState({ clients: { [HOME]: api } });
    chat.apply({ t: "CHANNEL_CREATE", d: dm("10") }, HOME);
    during = () => {
      chat.apply({ t: "CHANNEL_DELETE", d: { id: "10", guild_id: null } }, HOME);
      chat.apply({ t: "CHANNEL_CREATE", d: dm("10") }, HOME);
    };
    await closeDm(useChat.getState().dms[key]!);
    expect(useChat.getState().dms[key]).toBeDefined();
    during = () => {};
    await closeDm(useChat.getState().dms[key]!);
    expect(useChat.getState().dms[key]).toBeUndefined();
  });
});
