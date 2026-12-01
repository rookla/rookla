import { describe, expect, it } from "vitest";

import { emptyTrust, mergeTrust, parseTrust, sameTrust, verifiedKeys, type TrustDoc } from "./trust";

const doc = (verified: TrustDoc["verified"], ownDevices: string[] = []): TrustDoc => ({ v: 1, verified, ownDevices });

describe("mergeTrust", () => {
  it("keeps the newest entry per contact, including removals", () => {
    const a = doc({ bob: { keys: ["k1"], at: "2026-12-01T10:00:00Z" }, carol: { keys: ["k5"], at: "2026-12-01T10:00:00Z" } });
    const b = doc({ bob: { keys: ["k1", "k2"], at: "2026-12-01T11:00:00Z" }, carol: { keys: null, at: "2026-12-01T12:00:00Z" } });
    const merged = mergeTrust(a, b);
    expect(verifiedKeys(merged)).toEqual({ bob: ["k1", "k2"] });
    expect(mergeTrust(b, a)).toEqual(merged);
  });

  it("unions own devices", () => {
    const merged = mergeTrust(doc({}, ["d2", "d1"]), doc({}, ["d3", "d1"]));
    expect(merged.ownDevices).toEqual(["d1", "d2", "d3"]);
  });

  it("detects whether anything changed", () => {
    const a = doc({ bob: { keys: ["k1"], at: "t" } }, ["d1"]);
    expect(sameTrust(mergeTrust(a, emptyTrust()), a)).toBe(true);
    expect(sameTrust(mergeTrust(a, doc({}, ["d2"])), a)).toBe(false);
  });
});

describe("parseTrust", () => {
  it("rejects foreign data", () => {
    expect(parseTrust({ v: 2 })).toBeNull();
    expect(parseTrust("x")).toBeNull();
    expect(parseTrust(emptyTrust())).toEqual(emptyTrust());
  });
});
