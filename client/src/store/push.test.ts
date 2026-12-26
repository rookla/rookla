import { afterEach, describe, expect, it, vi } from "vitest";

import type { PushDevice } from "../api/push";
import { choosePush, nativeError, newlyRead, pickDistributor, pushActive, usePush } from "./push";
import { useSession } from "./session";

const mocks = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: mocks.invoke, addPluginListener: vi.fn() }));

describe("push registration", () => {
  it("is forgotten on sign-out", async () => {
    usePush.setState({ device: { id: "1" } as PushDevice });
    expect(pushActive()).toBe(true);
    await useSession.getState().signOut();
    expect(pushActive()).toBe(false);
  });
});

describe("pickDistributor", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("keeps the last choice while it is installed", () => {
    vi.stubGlobal("localStorage", { getItem: () => "b" });
    const [a, b] = [{ id: "a", name: "A" }, { id: "b", name: "B" }];
    expect(pickDistributor([a, b])).toBe(b);
    expect(pickDistributor([a])).toBe(a);
    expect(pickDistributor([])).toBeUndefined();
  });
});

describe("newlyRead", () => {
  const read = (lastMessageId: string | null, lastReadId: string | null) => ({ lastMessageId, lastReadId, mentions: 0, mentionIds: [] });

  it("names the channels whose notifications can go", () => {
    const before = { "s|1": read("5", "3"), "s|2": read("5", "5"), "s|3": read("5", "3") };
    const now = { ...before, "s|1": read("5", "5"), "s|2": read("5", "5"), "s|3": read("5", "4"), "s|4": read("10", "9") };
    expect(newlyRead(before, now)).toEqual(["s|1"]);
    // On start nothing is known yet.
    expect(newlyRead({}, now)).toEqual(["s|1", "s|2"]);
  });
});

describe("choosePush", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    mocks.invoke.mockReset();
  });

  it("forgets the device when a failed change left no registration", async () => {
    vi.stubGlobal("window", { Notification: {} });
    vi.stubGlobal("Notification", { permission: "granted" });
    const status = { fcm: true, distributors: [], registration: null as unknown };
    mocks.invoke.mockImplementation((command: string) =>
      command.endsWith("register") ? Promise.reject({ message: "timeout", code: "timeout" }) : Promise.resolve(status),
    );
    // The old way still works: it stays.
    status.registration = { kind: "fcm" };
    usePush.setState({ device: { id: "1" } as PushDevice });
    await expect(choosePush({ kind: "unifiedpush", distributor: "a" })).rejects.toThrow("timeout");
    expect(pushActive()).toBe(true);
    status.registration = null;
    await expect(choosePush({ kind: "unifiedpush", distributor: "a" })).rejects.toThrow("timeout");
    expect(pushActive()).toBe(false);
  });
});

describe("nativeError", () => {
  it("keeps Errors", () => {
    const err = new Error("timeout");
    expect(nativeError(err)).toBe(err);
  });

  it("reads the plugin's {message, code} rejections", () => {
    expect(nativeError({ message: "SERVICE_NOT_AVAILABLE", code: "fcm_failed" }).message).toBe(
      "fcm_failed: SERVICE_NOT_AVAILABLE",
    );
    expect(nativeError({ message: "superseded" }).message).toBe("superseded");
    expect(nativeError({ code: "invalid_args" }).message).toBe("invalid_args");
  });

  it("never yields [object Object]", () => {
    expect(nativeError({ other: 1 }).message).toBe('{"other":1}');
    expect(nativeError("plain").message).toBe("plain");
  });
});
