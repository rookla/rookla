import { describe, expect, it } from "vitest";

import { welcomeParts, welcomeText } from "./welcome";

describe("welcome messages", () => {
  it("puts the member where the placeholder is", () => {
    expect(welcomeParts("Welcome, {user}!")).toEqual(["Welcome, ", "!"]);
    expect(welcomeText("{user} is here, hi {user}", "Ann")).toBe("Ann is here, hi Ann");
  });

  it("appends the member to a text without the placeholder", () => {
    expect(welcomeText("Welcome aboard!", "Ann")).toBe("Welcome aboard! — Ann");
  });
});
