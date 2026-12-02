import { describe, expect, it, vi } from "vitest";

import type { ApiClient } from "../api/client";
import type { User } from "../api/types";
import { resetTyping, sendTyping, TYPING_SEND_MS, TYPING_SHOW_MS, useTyping } from "./typing";

const alice: User = { id: "1", handle: "@alice:a", display_name: "Alice" } as User;

describe("typing", () => {
  it("tracks and clears typists per channel", () => {
    useTyping.getState().started("a", "c1", alice, 1000);
    expect(useTyping.getState().channels["a|c1"]?.["1"]?.until).toBe(1000 + TYPING_SHOW_MS);
    useTyping.getState().stopped("a", "c1", "1");
    expect(useTyping.getState().channels["a|c1"]?.["1"]).toBeUndefined();
  });

  it("throttles outgoing notices", () => {
    const typing = vi.fn(() => Promise.resolve());
    const api = { serverName: "a", typing } as unknown as ApiClient;
    sendTyping(api, "c2", 0);
    sendTyping(api, "c2", TYPING_SEND_MS - 1);
    expect(typing).toHaveBeenCalledTimes(1);
    sendTyping(api, "c2", TYPING_SEND_MS);
    expect(typing).toHaveBeenCalledTimes(2);
    resetTyping(api, "c2");
    sendTyping(api, "c2", TYPING_SEND_MS + 1);
    expect(typing).toHaveBeenCalledTimes(3);
  });
});
