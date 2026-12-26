import { beforeEach, expect, it } from "vitest";

import { attemptFor, clearComposers, composerOf, composerSession, forgetAttempt, patchComposer } from "./composer";

beforeEach(clearComposers);

it("keeps drafts and errors per channel", () => {
  patchComposer("s|1", { draft: "hello", sending: true });
  patchComposer("s|2", { draft: "other" });
  // The answer arrives while another channel is open.
  patchComposer("s|1", { sending: false, error: "failed" });
  expect(composerOf("s|1")).toMatchObject({ draft: "hello", sending: false, error: "failed" });
  expect(composerOf("s|2").error).toBeNull();
  patchComposer("s|1", { draft: "", error: null });
  expect(composerOf("s|1")).toBe(composerOf("s|3"));
});

it("repeats the same content with the same nonce", () => {
  const first = attemptFor("s|1", "hi", [], null);
  expect(attemptFor("s|1", "hi", [], null)).toBe(first);
  expect(attemptFor("s|2", "hi", [], null).nonce).not.toBe(first.nonce);
  expect(attemptFor("s|1", "hi!", [], null).nonce).not.toBe(first.nonce);
  const again = attemptFor("s|1", "hi", [], null);
  forgetAttempt("s|1");
  expect(attemptFor("s|1", "hi", [], null).nonce).not.toBe(again.nonce);
});

it("knows when a sign-out came in between", () => {
  const signedOut = composerSession();
  expect(signedOut()).toBe(false);
  clearComposers();
  expect(signedOut()).toBe(true);
  expect(composerSession()()).toBe(false);
});

it("uploads files again when their expiry changed", () => {
  const files = [{ key: "a", file: new File(["x"], "a.txt"), progress: null }];
  const first = attemptFor("s|9", "hi", files, null);
  first.uploads.set("a", { ids: ["1"] });
  expect(attemptFor("s|9", "hi", files, 3600).uploads.size).toBe(0);
});
