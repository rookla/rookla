import { describe, expect, it } from "vitest";

import de from "./locales/de.json";
import en from "./locales/en.json";

function keys(obj: object, prefix = ""): string[] {
  return Object.entries(obj).flatMap(([k, v]) =>
    typeof v === "object" && v !== null ? keys(v, `${prefix}${k}.`) : [`${prefix}${k}`],
  );
}

describe("locales", () => {
  it("German has exactly the same keys as English", () => {
    expect(keys(de).sort()).toEqual(keys(en).sort());
  });

  it("plural keys come in _one/_other pairs", () => {
    const all = keys(en);
    for (const key of all.filter((k) => k.endsWith("_one"))) {
      expect(all).toContain(key.replace(/_one$/, "_other"));
    }
  });

  it("strings with a count use plural keys", () => {
    // Counts that can be 1 must not read "1 members"; titles like
    // "Members — 3" are fine without.
    const singular = ["modal.joinGuild.preview"];
    const all = keys(en);
    for (const key of singular) expect(all).toContain(`${key}_one`);
  });
});
