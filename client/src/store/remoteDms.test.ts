import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ApiClient } from "../api/client";
import type { Channel, ServerEvent } from "../api/types";
import { keyOf, useChat } from "./chat";
import {
  clearClosedRemoteDms,
  closeUnreachableDm,
  trackRemoteDms,
  unreachableMatters,
  useClosedRemoteDms,
} from "./remoteDms";

const HOME = "home.example";
const REMOTE = "remote.example";
const me = { id: "1", handle: "@a:home.example", display_name: "A" };
const dm = (id: string): Channel => ({ id, kind: "dm", guild_id: null, name: null, topic: null, position: 0 });
const ready = (dms: Channel[]): ServerEvent => ({
  t: "READY",
  d: { user: me, guilds: [], dm_channels: dms, heartbeat_interval_ms: 30000 },
});

function apply(api: ApiClient, server: string, event: ServerEvent) {
  useChat.getState().apply(event, server);
  trackRemoteDms(api, server, event);
}

let api: ApiClient;
let closeDm: ReturnType<typeof vi.fn>;

beforeEach(() => {
  clearClosedRemoteDms();
  useChat.getState().reset();
  useChat.getState().setHomeServer(HOME);
  useChat.setState({
    remoteDms: [
      { server: REMOTE, channel_id: "20", with: "@b:remote.example", with_display_name: "B" },
      { server: REMOTE, channel_id: "21", with: "@c:remote.example", with_display_name: "C" },
    ],
  });
  closeDm = vi.fn(() => Promise.resolve({}));
  api = { closeDm } as unknown as ApiClient;
});

describe("closed remote DMs", () => {
  it("remembers which DMs were closed while their server was reachable", () => {
    apply(api, REMOTE, ready([dm("20")]));
    expect(useClosedRemoteDms.getState()).toEqual({ [keyOf(REMOTE, "21")]: "closed" });

    // Closed on another device, then opened again.
    apply(api, REMOTE, { t: "CHANNEL_DELETE", d: { id: "20", guild_id: null } });
    expect(useClosedRemoteDms.getState()[keyOf(REMOTE, "20")]).toBe("closed");
    apply(api, REMOTE, { t: "CHANNEL_CREATE", d: dm("21") });
    expect(useClosedRemoteDms.getState()[keyOf(REMOTE, "21")]).toBeUndefined();
  });

  it("closes a DM closed while unreachable once its server answers", async () => {
    closeUnreachableDm(REMOTE, "20");
    expect(useClosedRemoteDms.getState()[keyOf(REMOTE, "20")]).toBe("closing");

    apply(api, REMOTE, ready([dm("20"), dm("21")]));
    await vi.waitFor(() => expect(useClosedRemoteDms.getState()[keyOf(REMOTE, "20")]).toBe("closed"));
    expect(closeDm).toHaveBeenCalledWith("20");
    expect(keyOf(REMOTE, "20") in useChat.getState().dms).toBe(false);
    expect(keyOf(REMOTE, "21") in useChat.getState().dms).toBe(true);
  });

  it("shows the DM again when closing it fails", async () => {
    closeDm.mockReturnValue(Promise.reject(new Error("forbidden")));
    closeUnreachableDm(REMOTE, "20");
    apply(api, REMOTE, ready([dm("20")]));
    await vi.waitFor(() => expect(useClosedRemoteDms.getState()[keyOf(REMOTE, "20")]).toBeUndefined());
    expect(keyOf(REMOTE, "20") in useChat.getState().dms).toBe(true);
  });

  it("forgets DMs the home server no longer lists", () => {
    closeUnreachableDm(REMOTE, "99");
    closeUnreachableDm(REMOTE, "20");
    trackRemoteDms(api, HOME, ready([]));
    expect(Object.keys(useClosedRemoteDms.getState())).toEqual([keyOf(REMOTE, "20")]);
  });

  it("doesn't report an unreachable server that only hosts closed DMs", () => {
    const matters = () => unreachableMatters(REMOTE);
    expect(matters()).toBe(true);
    closeUnreachableDm(REMOTE, "20");
    expect(matters()).toBe(true);
    closeUnreachableDm(REMOTE, "21");
    expect(matters()).toBe(false);
    // A guild there counts too.
    apply(api, REMOTE, {
      t: "GUILD_CREATE",
      d: { id: "100", name: "G", owner_id: "1", created_at: "", roles: [], my_permissions: "0", channels: [] },
    });
    expect(matters()).toBe(true);
  });
});
