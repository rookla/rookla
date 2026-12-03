import { describe, expect, it } from "vitest";

import { BUILTIN_THEMES, exportTheme, importTheme, isColor, parseTheme, resolveTheme, toHex6 } from "./theme";

describe("themes", () => {
  it("accepts only plain hex colours", () => {
    expect(isColor("#abc")).toBe(true);
    expect(isColor("#A0B1C2")).toBe(true);
    expect(isColor("#a0b1c2ff")).toBe(true);
    for (const bad of ["red", "#abcd", "url(https://x)", "#fff;background:url(x)", "var(--x)", 3]) {
      expect(isColor(bad)).toBe(false);
    }
    expect(toHex6("#AbC")).toBe("#aabbcc");
    expect(toHex6("#a0b1c2ff")).toBe("#a0b1c2");
  });

  it("round-trips through a theme file and drops anything unsafe", () => {
    const midnight = BUILTIN_THEMES.find((t) => t.id === "midnight")!;
    const back = importTheme(exportTheme(midnight));
    expect(back.id).toMatch(/^custom-/);
    expect(back.base).toBe("dark");
    expect(back.colors.accent).toBe(midnight.colors.accent);

    const hostile = JSON.stringify({
      rookla_theme: 1,
      name: "  Evil \n theme  ",
      base: "light",
      colors: { bg: "url(https://evil.example/x)", text: "#000", "font-family": "#fff", accent: "#ABCDEF" },
    });
    const parsed = importTheme(hostile);
    expect(parsed.name).toBe("Evil theme");
    expect(parsed.colors).toEqual({ text: "#000", accent: "#abcdef" });
  });

  it("rejects files that are not themes", () => {
    expect(() => importTheme("not json")).toThrow();
    expect(() => importTheme(JSON.stringify({ name: "x", base: "dark", colors: {} }))).toThrow();
    expect(() => importTheme(JSON.stringify({ rookla_theme: 1, name: "x", base: "blue" }))).toThrow();
    expect(parseTheme({ name: "", base: "dark" }, "custom-1")).toBeNull();
  });

  it("resolves the system choice and unknown themes", () => {
    expect(resolveTheme("system", [], true).id).toBe("dark");
    expect(resolveTheme("system", [], false).id).toBe("light");
    expect(resolveTheme("custom-gone", [], true).id).toBe("dark");
    expect(resolveTheme("forest", [], false).id).toBe("forest");
  });
});
