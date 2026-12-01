import { describe, expect, it } from "vitest";

import { checkScan, formatSafetyNumber, qrPayload, safetyNumber, userDigits, verificationStatus } from "./safety";

const alice = { handle: "@alice:a.example", keys: ["k1", "k2"] };
const bob = { handle: "@bob:b.example", keys: ["k3"] };

describe("safety numbers", () => {
  it("are 60 digits and the same for both sides", async () => {
    const ab = await safetyNumber(alice, bob);
    expect(ab).toMatch(/^\d{60}$/);
    expect(await safetyNumber(bob, alice)).toBe(ab);
    expect(formatSafetyNumber(ab)).toHaveLength(12);
  });

  it("ignore key order but change with any key", async () => {
    const base = await userDigits(alice.handle, ["k1", "k2"]);
    expect(await userDigits(alice.handle, ["k2", "k1"])).toBe(base);
    expect(await userDigits(alice.handle, ["k1", "k2", "k9"])).not.toBe(base);
    expect(await userDigits(alice.handle, ["k1"])).not.toBe(base);
    expect(await userDigits("@alice:other.example", ["k1", "k2"])).not.toBe(base);
  });
});

describe("QR codes", () => {
  it("match only the same pair and number", async () => {
    const digits = await safetyNumber(alice, bob);
    const code = qrPayload(alice.handle, bob.handle, digits);
    expect(checkScan(code, bob.handle, alice.handle, digits)).toBe("match");
    expect(checkScan(code, alice.handle, bob.handle, "0".repeat(60))).toBe("mismatch");
    expect(checkScan(code, alice.handle, "@carol:c.example", digits)).toBe("other_people");
    expect(checkScan("https://example.org", alice.handle, bob.handle, digits)).toBe("invalid");
  });
});

describe("verificationStatus", () => {
  it("flags new keys of verified contacts", () => {
    expect(verificationStatus(undefined, ["k1"])).toBe("unverified");
    expect(verificationStatus(["k1", "k2"], ["k1"])).toBe("verified");
    expect(verificationStatus(["k1"], ["k1", "k2"])).toBe("changed");
  });
});
