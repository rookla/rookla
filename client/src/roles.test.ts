import { describe, expect, it } from "vitest";

import type { Role } from "./api/types";
import { memberColor, parseRoleColor, rankOf, reorderedRoleIds, roleColorCss } from "./roles";

const role = (id: string, position: number, color = 0): Role => ({
  id,
  guild_id: "g",
  name: id,
  permissions: "0",
  position,
  color,
});

describe("role colours", () => {
  it("formats and parses hex colours", () => {
    expect(roleColorCss(0x3366cc)).toBe("#3366cc");
    expect(roleColorCss(0x0000ff)).toBe("#0000ff");
    expect(roleColorCss(0)).toBeUndefined();
    expect(parseRoleColor("#3366cc")).toBe(0x3366cc);
  });

  it("uses the highest coloured role", () => {
    const roles = [role("g", 0), role("low", 1, 0x111111), role("mid", 2), role("top", 3, 0x333333)];
    expect(memberColor(["low", "mid"], roles)).toBe("#111111");
    expect(memberColor(["low", "top"], roles)).toBe("#333333");
    expect(memberColor(["mid"], roles)).toBeUndefined();
  });
});

describe("reorderedRoleIds", () => {
  const roles = [role("g", 0), role("a", 1), role("b", 2), role("c", 3)];

  it("moves a role and returns bottom-to-top order without @everyone", () => {
    // Display order is c, b, a; move a to the top.
    expect(reorderedRoleIds(roles, "g", "a", 0)).toEqual(["b", "c", "a"]);
    // Move c to the bottom.
    expect(reorderedRoleIds(roles, "g", "c", 2)).toEqual(["c", "a", "b"]);
  });
});

describe("rankOf", () => {
  const guild = {
    id: "100",
    owner_id: "1",
    roles: [
      { id: "100", guild_id: "100", name: "@everyone", permissions: "0", position: 0 },
      { id: "5", guild_id: "100", name: "Mod", permissions: "0", position: 2 },
      { id: "6", guild_id: "100", name: "Helper", permissions: "0", position: 1 },
    ],
  };

  it("ranks the owner above everyone and others at their highest role", () => {
    expect(rankOf(guild, "1", [])).toBe(Number.POSITIVE_INFINITY);
    expect(rankOf(guild, "2", ["6", "5"])).toBe(2);
    expect(rankOf(guild, "3", ["100"])).toBe(0);
    expect(rankOf(guild, "4", undefined)).toBe(0);
  });
});
