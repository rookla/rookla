import { beforeEach, describe, expect, it, vi } from "vitest";

import { ApiError, type ApiClient } from "../api/client";
import { loadPreview, loadPreviewImage, NO_PREVIEW_TTL_MS } from "./previews";
import { useSession } from "./session";

const preview = { url: "https://a.example/", title: "A" };

function fakeApi(serverName: string) {
  return {
    serverName,
    linkPreview: vi.fn(async (): Promise<typeof preview> => preview),
    linkPreviewImage: vi.fn(async () => new Blob(["x"], { type: "image/png" })),
  };
}

let api: ReturnType<typeof fakeApi>;

beforeEach(() => {
  api = fakeApi("home.example");
  // Switching accounts clears the cache.
  useSession.setState({ api: api as unknown as ApiClient });
});

describe("link preview cache", () => {
  it("doesn't keep a failed request but keeps 'no preview'", async () => {
    api.linkPreview.mockRejectedValueOnce(new Error("offline"));
    expect(await loadPreview("https://a.example/")).toBeNull();
    expect(await loadPreview("https://a.example/")).toEqual(preview);
    expect(api.linkPreview).toHaveBeenCalledTimes(2);

    api.linkPreview.mockRejectedValueOnce(new ApiError(404, "no_preview", "none"));
    expect(await loadPreview("https://b.example/")).toBeNull();
    expect(await loadPreview("https://b.example/")).toBeNull();
    expect(api.linkPreview).toHaveBeenCalledTimes(3);
  });

  it("asks again once the server would fetch a failed page again", async () => {
    vi.useFakeTimers();
    try {
      api.linkPreview.mockRejectedValueOnce(new ApiError(404, "no_preview", "none"));
      expect(await loadPreview("https://c.example/")).toBeNull();
      await vi.advanceTimersByTimeAsync(NO_PREVIEW_TTL_MS - 1000);
      expect(await loadPreview("https://c.example/")).toBeNull();
      expect(api.linkPreview).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(1000);
      expect(await loadPreview("https://c.example/")).toEqual(preview);
      expect(api.linkPreview).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("is per home account and releases image URLs on sign-out", async () => {
    const created = vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:1");
    const revoked = vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
    expect(await loadPreviewImage("https://a.example/i.png")).toBe("blob:1");
    expect(await loadPreview("https://a.example/")).toEqual(preview);

    useSession.setState({ api: null });
    expect(revoked).toHaveBeenCalledWith("blob:1");

    const next = fakeApi("other.example");
    useSession.setState({ api: next as unknown as ApiClient });
    await loadPreview("https://a.example/");
    expect(next.linkPreview).toHaveBeenCalledTimes(1);
    created.mockRestore();
    revoked.mockRestore();
  });
});
