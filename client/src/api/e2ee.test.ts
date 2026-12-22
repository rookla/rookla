import { describe, expect, it, vi } from "vitest";

import { ApiError, type ApiClient } from "./client";
import { claimKeyPackages } from "./e2ee";

type Body = { users: string[] };

describe("claimKeyPackages", () => {
  const users = Array.from({ length: 23 }, (_, i) => `u${i}:a.test`);
  const setup = (answer: (users: string[], call: number) => string[]) => {
    let call = 0;
    const request = vi.fn(async (_method: string, _path: string, body: Body) => ({
      key_packages: answer(body.users, call++).map((user) => ({ user })),
    }));
    const asked = () => request.mock.calls.map(([, , body]) => body.users.length);
    return { api: { request } as unknown as ApiClient, asked };
  };

  it("splits many users into requests the server accepts", async () => {
    const { api, asked } = setup((u) => u);
    const claimed = await claimKeyPackages(api, "1", null, users);
    expect(asked()).toEqual([10, 10, 3]);
    expect(claimed.map((k) => k.user)).toEqual(users);
  });

  it("asks for all participants in one request", async () => {
    const { api, asked } = setup(() => ["x:a.test"]);
    expect(await claimKeyPackages(api, "1", null)).toHaveLength(1);
    expect(asked()).toEqual([0]);
  });

  it("keeps what it claimed when a later request fails", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const { api } = setup((u, call) => {
      if (call === 1) throw new ApiError(429, "rate_limited", "slow down");
      return u;
    });
    expect(await claimKeyPackages(api, "1", null, users)).toHaveLength(10);
    warn.mockRestore();
  });

  it("fails when nothing could be claimed", async () => {
    const { api } = setup(() => {
      throw new ApiError(429, "rate_limited", "slow down");
    });
    await expect(claimKeyPackages(api, "1", null, users)).rejects.toThrow("slow down");
  });
});
