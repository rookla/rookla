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

describe("Gateway on a dead connection", () => {
  class FakeSocket {
    static readonly OPEN = 1;
    static all: FakeSocket[] = [];
    readyState = 1;
    sent: string[] = [];
    closed = false;
    onopen: (() => void) | null = null;
    onmessage: ((m: { data: string }) => void) | null = null;
    onclose: ((e: { code: number }) => void) | null = null;
    constructor(readonly url: string) {
      FakeSocket.all.push(this);
    }
    send(data: string) {
      this.sent.push(data);
    }
    close() {
      this.closed = true;
    }
    receive(event: unknown) {
      this.onmessage?.({ data: JSON.stringify(event) });
    }
  }

  beforeEach(() => {
    vi.useFakeTimers();
    FakeSocket.all = [];
    vi.stubGlobal("WebSocket", FakeSocket);
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("reconnects when heartbeats stay unanswered", async () => {
    const { gateway, statuses } = setup(() => Promise.resolve("token"));
    gateway.start();
    await vi.advanceTimersByTimeAsync(0);
    const first = FakeSocket.all[0]!;
    first.receive({ t: "READY", d: { heartbeat_interval_ms: 1000 } });
    await vi.advanceTimersByTimeAsync(1000);
    first.receive({ t: "HEARTBEAT_ACK" });
    await vi.advanceTimersByTimeAsync(1000);
    expect(first.closed).toBe(false);
    await vi.advanceTimersByTimeAsync(1000);
    expect(first.closed).toBe(true);
    expect(statuses.at(-1)).toBe("reconnecting");
    await vi.advanceTimersByTimeAsync(2000);
    expect(FakeSocket.all).toHaveLength(2);
    // The old connection's late end doesn't disturb the new one.
    first.onclose?.({ code: 1006 });
    await vi.advanceTimersByTimeAsync(5000);
    expect(FakeSocket.all).toHaveLength(2);
    gateway.stop();
  });

  it("gives up connections that never get ready", async () => {
    const { gateway } = setup(() => Promise.resolve("token"));
    gateway.start();
    await vi.advanceTimersByTimeAsync(19_000);
    expect(FakeSocket.all).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(3000);
    expect(FakeSocket.all[0]!.closed).toBe(true);
    expect(FakeSocket.all).toHaveLength(2);
    gateway.stop();
  });
});

describe("Gateway with a late close event", () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("keeps the timers of the new connection", async () => {
    vi.useFakeTimers();
    const sockets: FakeSocket[] = [];
    class FakeSocket {
      onopen: () => void = () => {};
      onmessage: (m: { data: string }) => void = () => {};
      onclose: (e: { code: number }) => void = () => {};
      send = vi.fn();
      close = vi.fn();
      constructor() {
        sockets.push(this);
      }
    }
    vi.stubGlobal("WebSocket", FakeSocket);
    const { gateway } = setup(() => Promise.resolve("token"));
    gateway.start();
    // The first one never answers and is given up; the pause until the next
    // one is random.
    for (let i = 0; i < 1200 && sockets.length < 2; i++) await vi.advanceTimersByTimeAsync(100);
    const old = sockets[0]!;
    const current = sockets.at(-1)!;
    expect(current).not.toBe(old);
    current.onmessage({ data: JSON.stringify({ t: "READY", d: { heartbeat_interval_ms: 1000 } }) });
    old.onclose({ code: 1006 });
    await vi.advanceTimersByTimeAsync(1000);
    expect(current.send).toHaveBeenCalledWith(JSON.stringify({ op: "heartbeat" }));
    gateway.stop();
  });
});
