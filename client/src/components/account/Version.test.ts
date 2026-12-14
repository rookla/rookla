import { afterEach, describe, expect, it, vi } from "vitest";

import { healthUrl, serverVersion } from "./Version";

describe("healthUrl", () => {
  it("sits next to the API base", () => {
    expect(healthUrl("https://chat.example.org/api/v0")).toBe("https://chat.example.org/health");
    expect(healthUrl("https://chat.example.org/api/v0/")).toBe("https://chat.example.org/health");
    expect(healthUrl("https://example.org/rookla/api/v0")).toBe("https://example.org/rookla/health");
  });

  it("is unknown for other API bases", () => {
    expect(healthUrl("https://chat.example.org/api/v1")).toBeNull();
  });
});

describe("serverVersion", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("reads the version from /health", async () => {
    const fetch = vi.fn().mockResolvedValue(new Response(JSON.stringify({ status: "ok", version: "0.1.1" })));
    vi.stubGlobal("fetch", fetch);
    expect(await serverVersion("https://chat.example.org/api/v0")).toBe("0.1.1");
    expect(fetch).toHaveBeenCalledWith("https://chat.example.org/health", { signal: undefined });
  });

  it("is null when the server doesn't answer", async () => {
    vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new TypeError("offline")));
    expect(await serverVersion("https://chat.example.org/api/v0")).toBeNull();
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response("{}", { status: 503 })));
    expect(await serverVersion("https://chat.example.org/api/v0")).toBeNull();
  });
});
