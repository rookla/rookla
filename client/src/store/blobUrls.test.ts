import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { BlobUrls } from "./blobUrls";

describe("BlobUrls", () => {
  const revoked: string[] = [];
  beforeEach(() => {
    revoked.length = 0;
    vi.spyOn(URL, "revokeObjectURL").mockImplementation((url) => void revoked.push(url));
  });
  afterEach(() => vi.restoreAllMocks());

  const file = (name: string, bytes = 10) => () => Promise.resolve({ value: name, urls: [`blob:${name}`], bytes });

  it("drops the oldest unused ones above the limit, never used ones", async () => {
    const cache = new BlobUrls<string>(20);
    for (const name of ["a", "b", "c", "d"]) await cache.acquire(name, file(name));
    expect(revoked).toEqual([]);
    for (const name of ["b", "c", "d"]) cache.release(name);
    expect(revoked).toEqual(["blob:b"]);
    expect(cache.peek("a")).toBe("a");
    expect(cache.peek("b")).toBeUndefined();
  });

  it("loads once for several users and again after a failure", async () => {
    const cache = new BlobUrls<string>(0);
    const load = vi.fn(file("a"));
    await Promise.all([cache.acquire("a", load), cache.acquire("a", load)]);
    expect(load).toHaveBeenCalledTimes(1);
    cache.release("a");
    expect(cache.peek("a")).toBe("a");
    cache.release("a");
    expect(cache.peek("a")).toBeUndefined();

    await expect(cache.acquire("x", () => Promise.reject(new Error("offline")))).rejects.toThrow("offline");
    await expect(cache.acquire("x", file("x"))).resolves.toBe("x");
  });

  it("revokes what arrives after a clear", async () => {
    const cache = new BlobUrls<string>(100);
    const p = cache.acquire("a", file("a"));
    cache.clear();
    await p;
    expect(revoked).toEqual(["blob:a"]);
    cache.release("a");
  });
});
