import { beforeEach, describe, expect, it } from "vitest";

import { recordViewerEvent, useViewers, viewerTest } from "./viewers";

describe("viewerTest", () => {
  it("follows the list the server gave", () => {
    expect(viewerTest(undefined)("1")).toBe(true);
    expect(viewerTest({ count: 2 })("1")).toBe(true);
    const only = viewerTest({ count: 1, only: ["1"] });
    expect([only("1"), only("2")]).toEqual([true, false]);
    const except = viewerTest({ count: 1, except: ["1"] });
    expect([except("1"), except("2")]).toEqual([false, true]);
  });
});

describe("recordViewerEvent", () => {
  beforeEach(() => useViewers.setState({ viewers: {}, versions: { "a|1": 0, "a|2": 0, "b|1": 0 } }));

  it("marks only the guild an event belongs to", () => {
    recordViewerEvent("a", { t: "ROLE_DELETE", d: { id: "5", guild_id: "1" } });
    expect(useViewers.getState().versions).toEqual({ "a|1": 1, "a|2": 0, "b|1": 0 });
    recordViewerEvent("a", { t: "MESSAGE_DELETE", d: { id: "5", channel_id: "1" } });
    expect(useViewers.getState().versions["a|1"]).toBe(1);
  });
});
