import { describe, expect, it } from "vitest";

import { DECORATION_SIZE, decorationPath, isAnimated, placement } from "./decorations";

const bytes = (...parts: (string | number[])[]) =>
  new Uint8Array(parts.flatMap((p) => (typeof p === "string" ? [...p].map((c) => c.charCodeAt(0)) : p)));

describe("isAnimated", () => {
  const frame = [0x21, 0xf9, 0x04, 0, 0, 0, 0, 0];
  it("counts GIF frames", () => {
    expect(isAnimated(bytes("GIF89a", [1, 0, 1, 0, 0, 0, 0], frame))).toBe(false);
    expect(isAnimated(bytes("GIF89a", [1, 0, 1, 0, 0, 0, 0], frame, frame))).toBe(true);
  });
  it("reads the WebP animation flag", () => {
    expect(isAnimated(bytes("RIFF", [0, 0, 0, 0], "WEBPVP8X", [10, 0, 0, 0, 0x12]))).toBe(true);
    expect(isAnimated(bytes("RIFF", [0, 0, 0, 0], "WEBPVP8X", [10, 0, 0, 0, 0x10]))).toBe(false);
    expect(isAnimated(bytes("RIFF", [0, 0, 0, 0], "WEBPVP8 ", [10, 0, 0, 0, 0x02]))).toBe(false);
  });
  it("finds the PNG animation chunk", () => {
    const png = [0x89, ...bytes("PNG"), 13, 10, 26, 10];
    const chunk = (type: string) => bytes([0, 0, 0, 1], type, [0, 0, 0, 0, 0]);
    expect(isAnimated(bytes(png, [...chunk("IHDR")], [...chunk("acTL")], [...chunk("IDAT")]))).toBe(true);
    expect(isAnimated(bytes(png, [...chunk("IHDR")], [...chunk("IDAT")], [...chunk("acTL")]))).toBe(false);
  });
  it("survives broken files", () => {
    expect(isAnimated(bytes())).toBe(false);
    expect(isAnimated(bytes("RIFF"))).toBe(false);
  });
});

describe("placement", () => {
  it("fits frames in and scales them around the centre", () => {
    const { width } = DECORATION_SIZE.frame;
    expect(placement("frame", 100, 50, 0.5)).toEqual({ x: 0, y: width / 4, width, height: width / 2 });
    expect(placement("frame", 100, 100, 1)).toEqual({ x: -width / 2, y: -width / 2, width: width * 2, height: width * 2 });
  });
  it("fills nameplates and banners and moves the visible part", () => {
    const { width, height } = DECORATION_SIZE.banner;
    expect(placement("banner", width, height * 2, 0)).toMatchObject({ width, height: height * 2 });
    expect(placement("banner", width, height * 2, 0).y).toBeCloseTo(0);
    expect(placement("banner", width, height * 2, 1).y).toBe(-height);
  });
});

it("loads other servers' images through the home server", () => {
  expect(decorationPath("a.example", "a.example", "ff")).toBe("/decorations/images/ff");
  expect(decorationPath("a.example", "b.example:8448", "ff")).toBe("/decoration-proxy?server=b.example%3A8448&hash=ff");
});
