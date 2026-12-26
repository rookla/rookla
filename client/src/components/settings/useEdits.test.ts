import { expect, it } from "vitest";

import { applyBits, changedFields, editBits, NO_BITS, withoutSaved } from "./useEdits";

it("sends only what was edited, compared with the current values", () => {
  // Someone else renamed it since the form was opened.
  const current = { name: "renamed", topic: "old", limit: 0 };
  expect(changedFields(current, { topic: "new" })).toEqual({ topic: "new" });
  expect(changedFields(current, { topic: "old" })).toEqual({});
  expect(withoutSaved<typeof current>({ topic: "newer", limit: 3 }, { topic: "new", limit: 3 })).toEqual({ topic: "newer" });
});

it("keeps permission bits someone else changed meanwhile", () => {
  let edits = editBits(NO_BITS, "1", "3"); // switched bit 2 on
  edits = editBits(edits, "3", "2"); // and bit 1 off
  // Meanwhile bit 4 was granted by someone else.
  expect(applyBits("5", edits)).toBe("6");
  edits = editBits(edits, "6", "7"); // bit 1 back on
  expect(applyBits("5", edits)).toBe("7");
});
