import { describe, expect, it } from "vitest";

import { formatInvite, inviteAppLink, inviteLink, parseInvite } from "./invites";

describe("invite references", () => {
  const home = "home.example";

  it("parses the canonical code@server form", () => {
    expect(parseInvite(" Xy3_aB9-kLq@Chat.Example.org ", home)).toEqual({
      code: "Xy3_aB9-kLq",
      server: "chat.example.org",
    });
    expect(parseInvite(formatInvite("abc", "localhost:8090"), home)).toEqual({
      code: "abc",
      server: "localhost:8090",
    });
  });

  it("treats a bare code as an invite to the home server", () => {
    expect(parseInvite("abc", home)).toEqual({ code: "abc", server: home });
  });

  it("accepts invite links", () => {
    expect(parseInvite("https://chat.example.org/invite/abc", home)).toEqual({
      code: "abc",
      server: "chat.example.org",
    });
  });

  it("accepts links that name the server", () => {
    const ref = { code: "a_b-1", server: "chat.example.org:8443" };
    expect(parseInvite(inviteLink(ref.code, ref.server, "https://app.example.org"), home)).toEqual(ref);
    expect(parseInvite(inviteAppLink(formatInvite(ref.code, ref.server)), home)).toEqual(ref);
    // Some systems encode the @ or add a slash.
    expect(parseInvite("rookla://invite/abc%40chat.example.org/", home)).toEqual({ code: "abc", server: "chat.example.org" });
  });

  it("rejects other app links", () => {
    expect(parseInvite("rookla://settings/abc@chat.example.org", home)).toBeNull();
    expect(parseInvite("rookla://invite/a/b@chat.example.org", home)).toBeNull();
    // A bare code names no server when there is no home server.
    expect(parseInvite("rookla://invite/abc", "")).toBeNull();
  });

  it("rejects garbage", () => {
    expect(parseInvite("", home)).toBeNull();
    expect(parseInvite("a b@c", home)).toBeNull();
    expect(parseInvite("abc@", home)).toBeNull();
    expect(parseInvite("abc@evil/../x", home)).toBeNull();
  });
});
