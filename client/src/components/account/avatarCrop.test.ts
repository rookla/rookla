import { describe, expect, it } from "vitest";

import { clampCrop, MAX_ZOOM, outputSize, sourceRect, zoomAt } from "./avatarCrop";

const VIEW = 200;

describe("avatar crop geometry", () => {
  it("shows the centred short side at zoom 1", () => {
    // 400x200 landscape: the full height, the middle 200 columns.
    expect(sourceRect({ zoom: 1, x: 0, y: 0 }, 400, 200, VIEW)).toEqual({ sx: 100, sy: 0, size: 200 });
    // Portrait at twice the viewport size.
    expect(sourceRect({ zoom: 1, x: 0, y: 0 }, 400, 800, VIEW)).toEqual({ sx: 0, sy: 200, size: 400 });
  });

  it("keeps the image covering the viewport", () => {
    // Landscape at zoom 1 can only move horizontally, by half the overflow.
    expect(clampCrop({ zoom: 1, x: 500, y: 50 }, 400, 200, VIEW)).toEqual({ zoom: 1, x: 100, y: 0 });
    expect(clampCrop({ zoom: 1, x: -500, y: 0 }, 400, 200, VIEW).x).toBe(-100);
    const edge = sourceRect(clampCrop({ zoom: 1, x: 500, y: 0 }, 400, 200, VIEW), 400, 200, VIEW);
    expect(edge.sx).toBe(0);
    expect(clampCrop({ zoom: 99, x: 0, y: 0 }, 100, 100, VIEW).zoom).toBe(MAX_ZOOM);
    expect(clampCrop({ zoom: 0.1, x: 0, y: 0 }, 100, 100, VIEW).zoom).toBe(1);
  });

  it("zooms around the pointer", () => {
    // Zooming at the right edge keeps the right edge of the source in place.
    const before = sourceRect({ zoom: 1, x: 0, y: 0 }, 200, 200, VIEW);
    const after = sourceRect(zoomAt({ zoom: 1, x: 0, y: 0 }, 2, VIEW / 2, 0, 200, 200, VIEW), 200, 200, VIEW);
    expect(after.size).toBe(before.size / 2);
    expect(after.sx + after.size).toBe(before.sx + before.size);
    expect(after.sy).toBe(50);
  });

  it("never upscales small crops", () => {
    expect(outputSize(4000)).toBe(512);
    expect(outputSize(120.4)).toBe(120);
    expect(outputSize(0.2)).toBe(1);
  });
});
