import { describe, expect, it } from "vitest";

import { excerpt, highlightParts, matchesTerms, searchTerms } from "./search";

describe("search helpers", () => {
  it("splits words and phrases like the server", () => {
    expect(searchTerms('Hello  "big World" hello')).toEqual(["hello", "big world"]);
    expect(searchTerms('  "" ')).toEqual([]);
  });

  it("requires every term", () => {
    expect(matchesTerms(["The Quick fox", "notes.txt"], ["quick", "notes"])).toBe(true);
    expect(matchesTerms(["The Quick fox"], ["quick", "dog"])).toBe(false);
    expect(matchesTerms(["anything"], [])).toBe(false);
  });

  it("highlights all occurrences, merging overlaps", () => {
    expect(highlightParts("Abcabc", ["bc", "ca"])).toEqual([
      { text: "A", match: false },
      { text: "bcabc", match: true },
    ]);
    expect(highlightParts("none", ["x"])).toEqual([{ text: "none", match: false }]);
  });

  it("cuts long text around the first match", () => {
    const text = `${"a ".repeat(100)}needle${" b".repeat(100)}`;
    const cut = excerpt(text, ["needle"], 20);
    expect(cut.startsWith("…")).toBe(true);
    expect(cut.endsWith("…")).toBe(true);
    expect(cut).toContain("needle");
    expect(excerpt("short", ["x"])).toBe("short");
  });
});
