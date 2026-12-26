import { describe, expect, it } from "vitest";

import {
  activeMention,
  fromWire,
  matchCandidates,
  mentionsMe,
  mentionsUser,
  toWire,
  typedName,
  typedTarget,
  type MentionTarget,
} from "./mentions";

const ann = { id: "1", handle: "@ann:a.example", display_name: "Ann" };
const annLee = { id: "2", handle: "@annlee:a.example", display_name: "Ann Lee" };
const bob1 = { id: "3", handle: "@bob:a.example", display_name: "Bob" };
const bob2 = { id: "4", handle: "@bob:b.example", display_name: "Bob" };
const mods = { id: "70", guild_id: "9", name: "Mods", permissions: "0", position: 1 };
const modsUser = { id: "5", handle: "@m:a.example", display_name: "Mods" };
const ctx = { users: [ann, annLee, bob1, bob2], roles: [mods] };

describe("mentions", () => {
  it("finds direct mentions", () => {
    expect(mentionsUser("hey <@12>", "12")).toBe(true);
    expect(mentionsUser("hey <@123>", "12")).toBe(false);
    // Like the server: not inside code or escaped.
    expect(mentionsUser("`<@12>`", "12")).toBe(false);
    expect(mentionsUser("```\n<@12>\n```", "12")).toBe(false);
    expect(mentionsUser("\\<@12>", "12")).toBe(false);
    expect(mentionsUser("**<@12>**", "12")).toBe(true);
  });

  it("knows when a message mentions me", () => {
    const m = { content: "x", mention_everyone: false, mention_here: true, mention_roles: ["70"] };
    expect(mentionsMe(m, "1", [], true)).toBe(true);
    expect(mentionsMe(m, "1", [], false)).toBe(false);
    expect(mentionsMe({ ...m, mention_here: false }, "1", ["70"], false)).toBe(true);
    expect(mentionsMe({ content: "<@1>" }, "1", undefined, false)).toBe(true);
    expect(mentionsMe({ content: "@everyone" }, "1", undefined, true)).toBe(false);
  });

  it("uses handles for ambiguous names", () => {
    expect(typedName(ann, ctx)).toBe("@Ann");
    expect(typedName(bob1, ctx)).toBe("@bob:a.example");
    expect(typedName(modsUser, { users: [modsUser], roles: [mods] })).toBe("@m:a.example");
  });

  it("never types a name that mentions everyone", () => {
    const user = { ...ann, display_name: "everyone" };
    const role = { ...mods, name: "here" };
    const context = { users: [user], roles: [role] };
    expect(toWire(typedTarget({ kind: "user", user }, context), context)).toBe(`<@${user.id}>`);
    expect(toWire(typedTarget({ kind: "role", role }, context), context)).toBe(`<@&${role.id}>`);
  });

  it("converts typed mentions to wire format and back", () => {
    const typed = "@Ann Lee and @Ann, not @Annabelle or mail@Ann; @bob:b.example @Mods @everyone";
    const wire = toWire(typed, ctx);
    expect(wire).toBe("<@2> and <@1>, not @Annabelle or mail@Ann; <@4> <@&70> @everyone");
    expect(fromWire(wire, ctx)).toBe(typed);
    expect(fromWire("<@99> <@&98>", ctx)).toBe("<@99> <@&98>");
  });

  it("finds the mention being typed", () => {
    expect(activeMention("hello @an", 9)).toEqual({ start: 6, query: "an" });
    expect(activeMention("@", 1)).toEqual({ start: 0, query: "" });
    expect(activeMention("mail@an", 7)).toBeNull();
    expect(activeMention("@ann done", 9)).toBeNull();
  });

  it("ranks candidates", () => {
    const targets: MentionTarget[] = [
      ...ctx.users.map((user) => ({ kind: "user" as const, user })),
      { kind: "role", role: mods },
      { kind: "everyone" },
      { kind: "here" },
    ];
    const ids = (q: string) =>
      matchCandidates(q, targets).map((t) => (t.kind === "user" ? t.user.id : t.kind === "role" ? t.role.id : t.kind));
    expect(ids("ann")).toEqual(["1", "2"]);
    expect(ids("lee")).toEqual(["2"]);
    expect(ids("bob:b")).toEqual(["4"]);
    expect(ids("mo")).toEqual(["70"]);
    expect(ids("ev")).toEqual(["everyone"]);
    expect(ids("her")).toEqual(["here"]);
  });
});
