import { describe, expect, it } from "vitest";

import {
  CHANNEL_PERMISSIONS,
  hasBit,
  overwriteState,
  setOverwriteState,
  toggleBit,
} from "./permissions";

describe("permission helpers", () => {
  it("toggles single bits without touching others", () => {
    let p = "0";
    p = toggleBit(p, "SEND_MESSAGES", true);
    p = toggleBit(p, "ADMINISTRATOR", true);
    expect(hasBit(p, "SEND_MESSAGES")).toBe(true);
    p = toggleBit(p, "SEND_MESSAGES", false);
    expect(hasBit(p, "SEND_MESSAGES")).toBe(false);
    expect(p).toBe(String(1n << 31n));
  });

  it("cycles overwrite states and never sets both allow and deny", () => {
    let o = { allow: "0", deny: "0" };
    expect(overwriteState(o.allow, o.deny, "VIEW_CHANNELS")).toBe("inherit");
    o = setOverwriteState(o.allow, o.deny, "VIEW_CHANNELS", "allow");
    expect(overwriteState(o.allow, o.deny, "VIEW_CHANNELS")).toBe("allow");
    o = setOverwriteState(o.allow, o.deny, "VIEW_CHANNELS", "deny");
    expect(overwriteState(o.allow, o.deny, "VIEW_CHANNELS")).toBe("deny");
    expect(hasBit(o.allow, "VIEW_CHANNELS")).toBe(false);
    o = setOverwriteState(o.allow, o.deny, "VIEW_CHANNELS", "inherit");
    expect(o).toEqual({ allow: "0", deny: "0" });
  });

  it("only offers channel-scoped permissions for overwrites", () => {
    expect(CHANNEL_PERMISSIONS).toEqual([
      "VIEW_CHANNELS",
      "SEND_MESSAGES",
      "ATTACH_FILES",
      "READ_HISTORY",
      "MENTION_EVERYONE",
      "CONNECT",
      "SPEAK",
      "VIDEO",
      "MANAGE_MESSAGES",
      "MANAGE_CHANNELS",
    ]);
  });
});
