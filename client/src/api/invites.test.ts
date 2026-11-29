import { describe, expect, it } from "vitest";

import { formatInvite, parseInvite } from "./invites";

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

  it("rejects garbage", () => {
    expect(parseInvite("", home)).toBeNull();
    expect(parseInvite("a b@c", home)).toBeNull();
    expect(parseInvite("abc@", home)).toBeNull();
    expect(parseInvite("abc@evil/../x", home)).toBeNull();
  });
});
