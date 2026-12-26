import { describe, expect, it } from "vitest";

import type { Message } from "../api/types";
import { decodePayload, fitPayload, encodePayload, resolveMessages, type Decrypted } from "./payload";

function msg(id: string, author: string, kind?: "application" | "commit"): Message {
  return {
    id,
    channel_id: "1",
    author: { id: "9", handle: author, display_name: author },
    content: kind ? "" : `plain ${id}`,
    created_at: "2026-11-29T10:00:00Z",
    edited_at: null,
    ...(kind ? { encrypted: { kind, data: "x", device_id: "5", epoch: 1 } } : {}),
  };
}

const alice = "@alice:a.example";
const bob = "@bob:b.example";
const sender = (user: string) => ({ user, device_id: "5" });

describe("payload", () => {
  it("round-trips and rejects malformed payloads", () => {
    const p = { v: 1, type: "text", body: "hi" } as const;
    expect(decodePayload(encodePayload(p))).toEqual(p);
    expect(decodePayload("not json")).toBeNull();
    expect(decodePayload(JSON.stringify({ v: 2, type: "text", body: "x" }))).toBeNull();
    expect(decodePayload(JSON.stringify({ v: 1, type: "edit", target: "abc", body: "x" }))).toBeNull();
    expect(decodePayload(JSON.stringify({ v: 1, type: "text", body: "x".repeat(4001) }))).toBeNull();
    const fk = "A".repeat(43);
    expect(decodePayload(JSON.stringify({ v: 1, type: "text", body: "x", fk }))).toEqual({ v: 1, type: "text", body: "x", fk });
    expect(decodePayload(JSON.stringify({ v: 1, type: "text", body: "x", fk: "short" }))).toBeNull();
  });
});

describe("resolveMessages", () => {
  it("hides commits, applies edits from the same user and flags problems", () => {
    const items = [
      msg("1", alice, "commit"),
      msg("2", alice, "application"),
      msg("3", bob, "application"),
      msg("4", bob, "application"), // bob tries to edit alice's message
      msg("5", alice, "application"), // alice edits her message
      msg("6", alice, "application"), // MLS sender is bob: forged author
      msg("7", bob, "application"), // not decrypted yet
      msg("8", bob, "application"), // failed
      msg("9", alice), // plaintext
    ];
    const d: Record<string, Decrypted> = {
      "2": { sender: sender(alice), payload: { v: 1, type: "text", body: "hello" } },
      "3": { sender: sender(bob), payload: { v: 1, type: "text", body: "hey" } },
      "4": { sender: sender(bob), payload: { v: 1, type: "edit", target: "2", body: "hacked" } },
      "5": { sender: sender(alice), payload: { v: 1, type: "edit", target: "2", body: "hello!" } },
      "6": { sender: sender(bob), payload: { v: 1, type: "text", body: "fake" } },
      "8": { error: "mls" },
    };
    const out = resolveMessages(items, (id) => d[id]);
    expect(out.map((m) => [m.message.id, m.body, m.edited, m.problem])).toEqual([
      ["2", "hello!", true, undefined],
      ["3", "hey", false, undefined],
      ["6", null, false, "sender_mismatch"],
      ["7", null, false, "pending"],
      ["8", null, false, "mls"],
      ["9", "plain 9", false, undefined],
    ]);
  });

  it("tells plaintext from before the encryption from later one", () => {
    const items = [msg("1", alice), msg("2", alice, "commit"), msg("3", bob), msg("4", bob, "application")];
    const d: Record<string, Decrypted> = { "4": { sender: sender(bob), payload: { v: 1, type: "text", body: "hi" } } };
    expect(resolveMessages(items, (id) => d[id]).map((m) => [m.message.id, m.plaintext])).toEqual([
      ["1", "before"],
      ["3", "after"],
      ["4", undefined],
    ]);
  });

  it("checks franking tags", () => {
    const tagged = (id: string, tag?: string): Message => {
      const m = msg(id, alice, "application");
      return { ...m, encrypted: { ...m.encrypted!, ...(tag ? { franking_tag: tag } : {}) } };
    };
    const fk = "K".repeat(43);
    const text = (body: string) => ({ v: 1 as const, type: "text" as const, body, fk });
    const items = [tagged("1", "T1"), tagged("2", "T2"), tagged("3"), tagged("4", "T4"), tagged("5", "bad")];
    const d: Record<string, Decrypted> = {
      "1": { sender: sender(alice), payload: text("ok"), franking: "T1" },
      "2": { sender: sender(alice), payload: text("lie"), franking: "other" },
      "3": { sender: sender(alice), payload: { v: 1, type: "text", body: "old" } },
      "4": { sender: sender(alice), payload: { v: 1, type: "edit", target: "1", body: "edited", fk }, franking: "T4" },
      "5": { sender: sender(alice), payload: { v: 1, type: "edit", target: "3", body: "forged", fk }, franking: "T5" },
    };
    const out = resolveMessages(items, (id) => d[id]);
    expect(out.map((m) => [m.message.id, m.body, m.problem, m.franking?.message])).toEqual([
      ["1", "edited", undefined, "4"],
      ["2", null, "franking_mismatch", undefined],
      ["3", "old", undefined, undefined],
    ]);
  });
});

describe("fitPayload", () => {
  const file = { id: "1", name: "a.png", type: "image/png", size: 1, key: "k".repeat(43), iv: "i".repeat(16) };

  it("shortens what recipients would refuse", () => {
    const fitted = fitPayload({ v: 1, type: "text", body: "", files: [{ ...file, name: "n".repeat(250) + ".png", type: "t".repeat(101), w: 0, h: 5 }] });
    const ref = fitted?.type === "text" ? fitted.files![0]! : null;
    expect(ref?.name).toHaveLength(200);
    expect(ref?.name.endsWith("….png")).toBe(true);
    expect(ref).toMatchObject({ type: "", id: "1" });
    expect(ref).not.toHaveProperty("w");
  });

  it("leaves the rest alone and refuses long text", () => {
    const payload = { v: 1 as const, type: "text" as const, body: "hi", files: [file] };
    expect(fitPayload(payload)).toEqual(payload);
    expect(fitPayload({ v: 1, type: "text", body: "x".repeat(4001) })).toBeNull();
  });
});
