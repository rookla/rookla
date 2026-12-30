import { describe, expect, it } from "vitest";

import { placePopover } from "./Popover";

const view = { width: 1000, height: 600 };
const size = { width: 300, height: 200 };
const at = (left: number, top: number) => ({ left, top, right: left + 50, bottom: top + 20 });

describe("placePopover", () => {
  it("opens to the right, or to the left at the right edge", () => {
    expect(placePopover(at(100, 50), size, view)).toEqual({ left: 158, top: 50 });
    expect(placePopover(at(900, 50), size, view)).toEqual({ left: 592, top: 50 });
  });

  it("stays on screen", () => {
    expect(placePopover(at(100, 580), size, view).top).toBe(392);
    expect(placePopover(at(100, 50), { width: 300, height: 900 }, view).top).toBe(8);
    expect(placePopover(at(100, 50), size, { width: 320, height: 600 }).left).toBe(12);
  });
});
