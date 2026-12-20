import { describe, expect, it } from "vitest";

import type { DecorationKind } from "../api/types";
import en from "../locales/en.json";
import { TEMPLATE_AREAS, templateSize, templateSvg } from "./decorationTemplates";
import { DECORATION_SIZE } from "./decorations";

const KINDS = Object.keys(TEMPLATE_AREAS) as DecorationKind[];

describe.each(KINDS)("template for %s", (kind) => {
  it("has the proportions of the kind and fits the server's limit", () => {
    const { width, height } = templateSize(kind);
    expect(width / height).toBe(DECORATION_SIZE[kind].width / DECORATION_SIZE[kind].height);
    expect(Math.max(width, height)).toBeLessThanOrEqual(2048);
  });
  it("labels every area of the legend", () => {
    const svg = templateSvg(kind, { area: (a) => `[${a}]`, guides: "Guides", art: "Art" });
    for (const area of Object.keys(TEMPLATE_AREAS[kind])) expect(svg).toContain(`[${area}]`);
    expect(Object.keys(en.decorations.template.areas[kind])).toEqual(Object.keys(TEMPLATE_AREAS[kind]));
  });
  it("escapes labels and leaves them out of the overlay", () => {
    const svg = templateSvg(kind, { area: () => "a < b & c", guides: 'say "hi"', art: "Art" });
    expect(svg).toContain("a &lt; b &amp; c");
    expect(svg).toContain("say &quot;hi&quot;");
    expect(templateSvg(kind, null)).not.toContain("<text");
  });
});
