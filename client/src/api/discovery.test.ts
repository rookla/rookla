import { describe, expect, it } from "vitest";

import { normalizeServerUrl } from "./discovery";

describe("normalizeServerUrl", () => {
  it("adds https when no scheme is given", () => {
    expect(normalizeServerUrl("chat.example.org")).toBe("https://chat.example.org");
  });

  it("keeps explicit schemes and strips trailing slashes", () => {
    expect(normalizeServerUrl(" http://localhost:8080/ ")).toBe("http://localhost:8080");
  });
});
