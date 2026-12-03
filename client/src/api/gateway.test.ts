import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ApiError, type ApiClient } from "./client";
import { Gateway, type GatewayStatus } from "./gateway";

function setup(getAccessToken: () => Promise<string>) {
  const api = { getAccessToken: vi.fn(getAccessToken), apiBaseUrl: "https://chat.example.org/api/v0" };
  const statuses: GatewayStatus[] = [];
  const gateway = new Gateway(
    api as unknown as ApiClient,
    () => {},
    (s) => statuses.push(s),
  );
  return { api, gateway, statuses };
}

describe("Gateway when the server can't be reached", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("keeps retrying when refreshing the token fails on the network", async () => {
    const { api, gateway, statuses } = setup(() => Promise.reject(new TypeError("Failed to fetch")));
    gateway.start();
    await vi.advanceTimersByTimeAsync(0);
    expect(statuses.at(-1)).toBe("reconnecting");
    expect(api.getAccessToken).toHaveBeenCalledTimes(1);

    await vi.advanceTimersByTimeAsync(31_000);
    expect(api.getAccessToken.mock.calls.length).toBeGreaterThan(1);
    expect(statuses).not.toContain("closed");
    gateway.stop();
  });

  it("gives up when the session is no longer valid", async () => {
    const { api, gateway, statuses } = setup(() =>
      Promise.reject(new ApiError(401, "unauthorized", "not logged in")),
    );
    gateway.start();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(statuses.at(-1)).toBe("closed");
    expect(api.getAccessToken).toHaveBeenCalledTimes(1);
  });

  it("retries right away on request", async () => {
    const { api, gateway } = setup(() => Promise.reject(new TypeError("Failed to fetch")));
    gateway.start();
    await vi.advanceTimersByTimeAsync(0);
    expect(api.getAccessToken).toHaveBeenCalledTimes(1);

    gateway.retryNow();
    await vi.advanceTimersByTimeAsync(0);
    expect(api.getAccessToken).toHaveBeenCalledTimes(2);

    // Not again while an attempt is running or after stopping.
    gateway.stop();
    gateway.retryNow();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(api.getAccessToken).toHaveBeenCalledTimes(2);
  });
});
