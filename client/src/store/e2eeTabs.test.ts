import { afterEach, describe, expect, it } from "vitest";

import { ApiError } from "../api/client";
import { applyPatch, diffState, TabLink, type StatePatch, type TabHandlers } from "./e2eeTabs";

const links: TabLink[] = [];
let n = 0;

function tab(name: string, overrides: Partial<TabHandlers> = {}) {
  const seen: { patches: StatePatch[]; events: [string, unknown][] } = { patches: [], events: [] };
  const link = new TabLink(name, {
    call: () => Promise.resolve(null),
    snapshot: () => ({ fields: { status: "ready" }, decrypted: { set: { "a|1": 1 }, del: [] }, full: true }),
    state: (p) => seen.patches.push(p),
    event: (e, d) => seen.events.push([e, d]),
    ...overrides,
  });
  links.push(link);
  return { link, seen };
}

const until = async (check: () => boolean) => {
  for (let i = 0; i < 100 && !check(); i++) await new Promise((r) => setTimeout(r, 5));
  expect(check()).toBe(true);
};

afterEach(() => {
  for (const l of links.splice(0)) l.close();
});

describe("e2ee tabs", () => {
  it("followers get the leader's state and run calls in the leader tab", async () => {
    const name = `test-${n++}`;
    const leader = tab(name, {
      call: async (fn, args) => {
        if (fn === "fail") throw new ApiError(409, "stale_epoch", "nope");
        return { fn, args };
      },
    });
    leader.link.lead();
    const follower = tab(name);
    follower.link.follow();
    await until(() => follower.seen.patches.length > 0);
    expect(follower.seen.patches[0]!.full).toBe(true);
    expect(follower.link.isFollowing).toBe(true);

    await expect(follower.link.call("send", [1, "x"])).resolves.toEqual({ fn: "send", args: [1, "x"] });
    const err = await follower.link.call("fail", []).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    expect((err as ApiError).code).toBe("stale_epoch");

    leader.link.emit("decrypted", { id: "5" });
    leader.link.publish({ fields: { status: "error" } });
    await until(() => follower.seen.events.length > 0 && follower.seen.patches.length > 1);
    expect(follower.seen.events[0]).toEqual(["decrypted", { id: "5" }]);
  });

  it("rejects calls waiting on a leader that was replaced", async () => {
    const name = `test-${n++}`;
    const old = tab(name, { call: () => new Promise(() => {}) });
    old.link.lead();
    const follower = tab(name);
    follower.link.follow();
    await until(() => follower.link.isFollowing);
    const pending = follower.link.call("slow", []).catch((e: unknown) => e);
    const next = tab(name);
    next.link.lead();
    const err = await pending;
    expect((err as ApiError).code).toBe("e2ee_tab_changed");
  });

  it("diffs and applies state, sending only changed decrypted entries", () => {
    const a = { status: "ready", decrypted: { x: 1, y: 2 }, channels: {} };
    expect(diffState(a, { ...a })).toBeNull();
    const b = { ...a, status: "error", decrypted: { x: 1, z: 3 } };
    const patch = diffState(a, b)!;
    expect(patch).toEqual({ fields: { status: "error" }, decrypted: { set: { z: 3 }, del: ["y"] } });
    expect(applyPatch(a, patch)).toEqual({ status: "error", decrypted: { x: 1, z: 3 } });
  });
});
