import { describe, expect, it } from "vitest";

import { fitInto, isAnimated } from "./media";
import { mediaKind } from "./store/files";

describe("media helpers", () => {
  it("fits images into a box", () => {
    expect(fitInto(1600, 1200, 400, 320)).toEqual({ w: 400, h: 300 });
    expect(fitInto(100, 2000, 400, 320)).toEqual({ w: 16, h: 320 });
    expect(fitInto(10, 10, 400, 320)).toEqual({ w: 10, h: 10 });
  });

  it("detects animations", () => {
    const bytes = (text: string) => new Uint8Array([...text].map((c) => c.charCodeAt(0)));
    expect(isAnimated(bytes("GIF89a"))).toBe(true);
    const webp = bytes("RIFF\0\0\0\0WEBPVP8X\0\0\0\0\0");
    expect(isAnimated(webp)).toBe(false);
    webp[20] = 0x02;
    expect(isAnimated(webp)).toBe(true);
    expect(isAnimated(bytes("\x89PNG"))).toBe(false);
  });

  it("only plays video and audio types", () => {
    expect(mediaKind("video/mp4")).toBe("video");
    expect(mediaKind("audio/mpeg")).toBe("audio");
    expect(mediaKind("text/html")).toBeNull();
    expect(mediaKind("video/mp4; x=<script>")).toBeNull();
  });
});
