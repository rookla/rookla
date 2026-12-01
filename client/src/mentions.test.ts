import { describe, expect, it } from "vitest";

import {
  activeMention,
  fromWire,
  matchCandidates,
  mentionsUser,
  splitMentions,
  toWire,
  typedName,
} from "./mentions";

const ann = { id: "1", handle: "@ann:a.example", display_name: "Ann" };
const annLee = { id: "2", handle: "@annlee:a.example", display_name: "Ann Lee" };
const bob1 = { id: "3", handle: "@bob:a.example", display_name: "Bob" };
const bob2 = { id: "4", handle: "@bob:b.example", display_name: "Bob" };
const all = [ann, annLee, bob1, bob2];

describe("mentions", () => {
  it("splits wire text", () => {
    expect(splitMentions("hi <@1>, <@22>!")).toEqual(["hi ", { id: "1" }, ", ", { id: "22" }, "!"]);
    expect(splitMentions("<@x> plain")).toEqual(["<@x> plain"]);
    expect(mentionsUser("hey <@12>", "12")).toBe(true);
    expect(mentionsUser("hey <@123>", "12")).toBe(false);
  });

  it("uses handles for ambiguous names", () => {
    expect(typedName(ann, all)).toBe("@Ann");
    expect(typedName(bob1, all)).toBe("@bob:a.example");
  });

  it("converts typed mentions to wire format and back", () => {
    const typed = "@Ann Lee and @Ann, not @Annabelle or mail@Ann; @bob:b.example";
    const wire = toWire(typed, all);
    expect(wire).toBe("<@2> and <@1>, not @Annabelle or mail@Ann; <@4>");
    expect(fromWire(wire, all)).toBe("@Ann Lee and @Ann, not @Annabelle or mail@Ann; @bob:b.example");
    expect(fromWire("<@99>", all)).toBe("<@99>");
  });

  it("finds the mention being typed", () => {
    expect(activeMention("hello @an", 9)).toEqual({ start: 6, query: "an" });
    expect(activeMention("@", 1)).toEqual({ start: 0, query: "" });
    expect(activeMention("mail@an", 7)).toBeNull();
    expect(activeMention("@ann done", 9)).toBeNull();
  });

  it("ranks candidates", () => {
    expect(matchCandidates("ann", all).map((u) => u.id)).toEqual(["1", "2"]);
    expect(matchCandidates("lee", all).map((u) => u.id)).toEqual(["2"]);
    expect(matchCandidates("bob:b", all).map((u) => u.id)).toEqual(["4"]);
  });
});
