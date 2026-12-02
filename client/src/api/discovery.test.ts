import { afterEach, describe, expect, it, vi } from "vitest";

import { fetchWellKnown, normalizeServerUrl } from "./discovery";

describe("normalizeServerUrl", () => {
  it("adds https when no scheme is given", () => {
    expect(normalizeServerUrl("chat.example.org")).toBe("https://chat.example.org");
  });

  it("keeps explicit schemes and strips trailing slashes", () => {
    expect(normalizeServerUrl(" http://localhost:8080/ ")).toBe("http://localhost:8080");
  });
});

const full = (name: string) => ({ server_name: name, api_base_url: "https://chat.example.org/api/v0", protocol_version: "0.1", signing_keys: [] });

function serve(docs: Record<string, unknown>) {
  const fetchMock = vi.fn(async (url: string) => {
    const doc = docs[url];
    return doc ? new Response(JSON.stringify(doc)) : new Response("", { status: 404 });
  });
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
}

describe("fetchWellKnown", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("follows one delegation", async () => {
    serve({
      "https://example.org/.well-known/rookla": { server_name: "example.org", delegate_to: "chat.example.org" },
      "https://chat.example.org/.well-known/rookla": full("example.org"),
    });
    const doc = await fetchWellKnown("example.org");
    expect(doc.api_base_url).toBe("https://chat.example.org/api/v0");
  });

  it("rejects a delegate that names another server", async () => {
    serve({
      "https://example.org/.well-known/rookla": { server_name: "example.org", delegate_to: "evil.example" },
      "https://evil.example/.well-known/rookla": full("evil.example"),
    });
    await expect(fetchWellKnown("example.org")).rejects.toThrow("delegation");
  });

  it("rejects chained delegations and odd hosts", async () => {
    serve({
      "https://a.example/.well-known/rookla": { server_name: "a.example", delegate_to: "b.example" },
      "https://b.example/.well-known/rookla": { server_name: "a.example", delegate_to: "c.example" },
      "https://c.example/.well-known/rookla": { server_name: "a.example", delegate_to: "x.example/path?" },
    });
    await expect(fetchWellKnown("a.example")).rejects.toThrow("delegation");
    await expect(fetchWellKnown("c.example")).rejects.toThrow("delegation");
  });
});
