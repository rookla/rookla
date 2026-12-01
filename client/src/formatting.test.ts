import { describe, expect, it } from "vitest";

import { shortcutMarker, toggleMarker } from "./formatting";

const key = (k: string, mods: Partial<{ ctrlKey: boolean; metaKey: boolean; shiftKey: boolean; altKey: boolean }> = {}) => ({
  key: k,
  ctrlKey: false,
  metaKey: false,
  shiftKey: false,
  altKey: false,
  ...mods,
});

describe("formatting shortcuts", () => {
  it("maps keys to markers", () => {
    expect(shortcutMarker(key("b", { ctrlKey: true }))).toBe("**");
    expect(shortcutMarker(key("I", { metaKey: true }))).toBe("*");
    expect(shortcutMarker(key("X", { ctrlKey: true, shiftKey: true }))).toBe("~~");
    expect(shortcutMarker(key("x", { ctrlKey: true }))).toBeNull();
    expect(shortcutMarker(key("b"))).toBeNull();
    expect(shortcutMarker(key("b", { ctrlKey: true, altKey: true }))).toBeNull();
  });

  it("wraps and unwraps the selection", () => {
    const wrapped = toggleMarker({ value: "say hello now", selectionStart: 4, selectionEnd: 9 }, "**");
    expect(wrapped).toEqual({ value: "say **hello** now", selectionStart: 6, selectionEnd: 11 });
    expect(toggleMarker(wrapped, "**")).toEqual({ value: "say hello now", selectionStart: 4, selectionEnd: 9 });
    expect(toggleMarker({ value: "**x**", selectionStart: 0, selectionEnd: 5 }, "**")).toEqual({
      value: "x",
      selectionStart: 0,
      selectionEnd: 1,
    });
  });

  it("keeps spaces outside and inserts empty markers at the caret", () => {
    expect(toggleMarker({ value: "a bold b", selectionStart: 1, selectionEnd: 7 }, "*")).toEqual({
      value: "a *bold* b",
      selectionStart: 3,
      selectionEnd: 7,
    });
    expect(toggleMarker({ value: "ab", selectionStart: 1, selectionEnd: 1 }, "`")).toEqual({
      value: "a``b",
      selectionStart: 2,
      selectionEnd: 2,
    });
  });
});
