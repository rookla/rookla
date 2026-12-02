import { describe, expect, it } from "vitest";

import { effectiveStatus, usePresence } from "./presence";

describe("presence", () => {
  it("turns online into idle while away only", () => {
    expect(effectiveStatus("online", true)).toBe("idle");
    expect(effectiveStatus("dnd", true)).toBe("dnd");
    expect(effectiveStatus("invisible", true)).toBe("invisible");
    expect(effectiveStatus("online", false)).toBe("online");
  });

  it("tracks statuses per server and drops offline users", () => {
    const p = usePresence.getState();
    p.ready("a", [], [{ user_id: "1", status: "online" }]);
    p.ready("b", [], [{ user_id: "1", status: "dnd" }]);
    p.update("a", { user_id: "2", status: "idle" });
    expect(usePresence.getState().statuses).toEqual({ "a|1": "online", "a|2": "idle", "b|1": "dnd" });
    p.update("a", { user_id: "1", status: "offline" });
    // A new snapshot replaces what was known about that server.
    p.ready("b", [], []);
    expect(usePresence.getState().statuses).toEqual({ "a|2": "idle" });
  });
});
