import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ApiError, type ApiClient } from "../api/client";
import type { BackupEntry, Device, Message } from "../api/types";

// ------------------------------------------------------------------ mocks

/** Survives `stopE2ee` + `startE2ee`, like IndexedDB across reloads. */
const disk = new Map<string, unknown>();

vi.mock("../e2ee/storage", () => {
  class SecureStore {
    constructor(private readonly scope: string) {}
    static async open(account: string) {
      return new SecureStore(`${account}:`);
    }
    async getBytes(name: string) {
      return (disk.get(this.scope + name) as Uint8Array | undefined) ?? null;
    }
    async putBytes(name: string, bytes: Uint8Array) {
      disk.set(this.scope + name, bytes);
    }
    async get(name: string) {
      return disk.get(this.scope + name) ?? null;
    }
    async put(name: string, value: unknown) {
      disk.set(this.scope + name, value);
    }
    async delete(name: string) {
      disk.delete(this.scope + name);
    }
    async list(prefix: string) {
      return [...disk.entries()]
        .filter(([k]) => k.startsWith(this.scope + prefix))
        .map(([k, v]) => [k.slice(this.scope.length), v]);
    }
    async wipe() {
      for (const k of [...disk.keys()]) if (k.startsWith(this.scope)) disk.delete(k);
    }
  }
  return { SecureStore };
});

vi.mock("../api/discovery", () => ({
  fetchWellKnown: async (url: string) => ({ server_name: new URL(url).host, signing_keys: [] }),
}));

vi.mock("../api/e2ee", () => ({
  listDevices: vi.fn(),
  registerDevice: vi.fn(),
  deleteDevice: vi.fn(async () => {}),
  uploadKeyPackages: vi.fn(async () => {}),
  getBackup: vi.fn(),
  createBackup: vi.fn(),
  uploadBackup: vi.fn(async () => {}),
  backupEntries: vi.fn(async () => []),
  listWelcomes: vi.fn(async () => []),
}));

const rest = await import("../api/e2ee");
const e2ee = await import("./e2ee");

/** A stand-in for the WebAssembly device: just a key and a certificate. */
class FakeDevice {
  constructor(
    public key: string,
    public cert: { payload: string; signature: string } | null = null,
  ) {}
  static generate() {
    return new FakeDevice(`key${++generated}`);
  }
  static importState(bytes: Uint8Array) {
    const s = JSON.parse(new TextDecoder().decode(bytes)) as { key: string; cert: FakeDevice["cert"] };
    return new FakeDevice(s.key, s.cert);
  }
  exportState() {
    return new TextEncoder().encode(JSON.stringify({ key: this.key, cert: this.cert }));
  }
  signatureKey() {
    return this.key;
  }
  me() {
    if (!this.cert) return undefined;
    const p = JSON.parse(this.cert.payload) as { user: string; device_id: string };
    return JSON.stringify({ user: p.user, device_id: p.device_id });
  }
  certificate() {
    return this.cert ? JSON.stringify(this.cert) : undefined;
  }
  setCertificate(cert: string) {
    const parsed = JSON.parse(cert) as NonNullable<FakeDevice["cert"]>;
    if ((JSON.parse(parsed.payload) as { signature_key: string }).signature_key !== this.key) {
      throw new Error("invalid_certificate: signature key mismatch");
    }
    this.cert = parsed;
    return this.me();
  }
  keyPackages() {
    return "[]";
  }
  pruneKeyPackages() {
    return false;
  }
  generateRecoveryKey() {
    return "recovery";
  }
  backupSeal(_key: string, _server: string, _channel: string, id: string, value: string) {
    return `sealed:${id}:${value}`;
  }
  free() {}
}
let generated = 0;

const wasm = {
  E2eeDevice: FakeDevice,
  recoveryKeyCheck: (key: string) => `check:${key}`,
  backupOpen: (_key: string, _server: string, _channel: string, _id: string, data: string) => {
    if (!data.startsWith("sealed:")) throw new Error("bad entry");
    return data.slice(data.indexOf(":", 7) + 1);
  },
  frankingTag: () => undefined,
};

const ACCOUNT = "alice:home.test";
const home = { serverName: "home.test", serverUrl: "https://home.test" } as unknown as ApiClient;

function deviceFor(key: string, id: string): Device {
  return {
    id,
    name: "Test",
    certificate: {
      payload: JSON.stringify({ user: ACCOUNT, device_id: id, signature_key: key }),
      signature: `sig-${id}`,
    },
    created_at: "2026-01-01T00:00:00Z",
    key_packages: 100,
    last_resort_at: new Date().toISOString(),
  } as unknown as Device;
}

/** The server's device table. */
let server: Device[] = [];

/** A minimal Web Locks API (jsdom has none): exclusive locks, one tab. */
type LockCallback = (lock: object | null) => Promise<unknown>;
const held = new Map<string, Promise<unknown>>();
const fakeLocks = {
  request(name: string, a: LockCallback | { ifAvailable?: boolean }, b?: LockCallback): Promise<unknown> {
    const options = typeof a === "function" ? {} : a;
    const callback = (typeof a === "function" ? a : b)!;
    const before = held.get(name);
    if (before && options.ifAvailable) return callback(null);
    const run = (before ?? Promise.resolve()).catch(() => {}).then(() => callback({ name }));
    const done = run.finally(() => {
      if (held.get(name) === done) held.delete(name);
    });
    held.set(name, done);
    return run;
  },
};
Object.defineProperty(navigator, "locks", { value: fakeLocks, configurable: true });

beforeEach(() => {
  disk.clear();
  server = [];
  generated = 0;
  vi.clearAllMocks();
  e2ee.setWasmLoader(async () => wasm as never);
  vi.mocked(rest.listDevices).mockImplementation(async () => [...server]);
  vi.mocked(rest.registerDevice).mockImplementation(async (_api, _name, key) => {
    if (server.some((d) => deviceKey(d) === key)) throw new ApiError(409, "device_exists", "exists");
    const device = deviceFor(key, `${server.length + 1}`);
    server.push(device);
    return device;
  });
  vi.mocked(rest.getBackup).mockRejectedValue(new ApiError(404, "not_found", "no backup"));
  vi.mocked(rest.createBackup).mockResolvedValue({ version: "7", key_check: "", created_at: "" } as never);
});

afterEach(async () => {
  await e2ee.stopE2ee(false);
  vi.useRealTimers();
});

const deviceKey = (d: Device) => (JSON.parse(d.certificate.payload) as { signature_key: string }).signature_key;

// ------------------------------------------------------------------ tests

describe("device registration", () => {
  it("resumes with the same key when the answer got lost", async () => {
    // The server registers the device, but the response never arrives.
    vi.mocked(rest.registerDevice).mockImplementationOnce(async (_api, _name, key) => {
      server.push(deviceFor(key, "1"));
      throw new TypeError("network error");
    });
    await e2ee.startE2ee(home, ACCOUNT);
    expect(e2ee.useE2ee.getState().status).toBe("error");
    await e2ee.stopE2ee(false);

    await e2ee.startE2ee(home, ACCOUNT);
    expect(e2ee.useE2ee.getState().status).toBe("ready");
    expect(e2ee.useE2ee.getState().device?.id).toBe("1");
    expect(server).toHaveLength(1);
    expect(rest.registerDevice).toHaveBeenCalledTimes(1);
  });

  it("registers the saved key again when registration failed", async () => {
    vi.mocked(rest.registerDevice).mockRejectedValueOnce(new TypeError("network error"));
    await e2ee.startE2ee(home, ACCOUNT);
    await e2ee.stopE2ee(false);

    await e2ee.startE2ee(home, ACCOUNT);
    expect(e2ee.useE2ee.getState().status).toBe("ready");
    expect(generated).toBe(1);
    const keys = vi.mocked(rest.registerDevice).mock.calls.map((c) => c[2]);
    expect(keys).toEqual(["key1", "key1"]);
    expect(server.map(deviceKey)).toEqual(["key1"]);
  });

  it("refuses to start without Web Locks", async () => {
    Object.defineProperty(navigator, "locks", { value: undefined, configurable: true });
    try {
      await e2ee.startE2ee(home, ACCOUNT);
      expect(e2ee.useE2ee.getState().status).toBe("unsupported");
      expect(rest.registerDevice).not.toHaveBeenCalled();
      expect(disk.size).toBe(0);
    } finally {
      Object.defineProperty(navigator, "locks", { value: fakeLocks, configurable: true });
    }
  });

  it("starts over when the device was removed", async () => {
    await e2ee.startE2ee(home, ACCOUNT);
    await e2ee.stopE2ee(false);
    server = [];

    await e2ee.startE2ee(home, ACCOUNT);
    expect(e2ee.useE2ee.getState().status).toBe("ready");
    expect(server.map(deviceKey)).toEqual(["key2"]);
  });
});

describe("key backup", () => {
  const channelKey = "chat.test|5";

  async function startWithBackup() {
    await e2ee.startE2ee(home, ACCOUNT);
    await e2ee.setupBackup();
  }

  const uploadsOf = (id: string) =>
    vi
      .mocked(rest.uploadBackup)
      .mock.calls.filter(([, , entries]) => entries.some((e: BackupEntry) => e.message_id === id));

  it("retries a failed upload instead of dropping the batch", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    disk.set(`${ACCOUNT}:msg:${channelKey}|9`, {
      sender: { user: "bob:chat.test", device_id: "3" },
      payload: { v: 1, type: "text", body: "hi" },
    });
    vi.mocked(rest.uploadBackup).mockImplementation(async (_api, _version, entries) => {
      if (entries.some((e) => e.message_id === "9") && uploadsOf("9").length === 1) {
        throw new TypeError("network error");
      }
    });
    await startWithBackup();
    await vi.waitFor(() => expect(uploadsOf("9")).toHaveLength(1));
    await vi.advanceTimersByTimeAsync(2000);
    expect(uploadsOf("9")).toHaveLength(2);
    expect(uploadsOf("9")[1]![2]).toEqual(uploadsOf("9")[0]![2]);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(uploadsOf("9")).toHaveLength(2);
  });

  it("doesn't retry an upload the server refused", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    disk.set(`${ACCOUNT}:msg:${channelKey}|9`, {
      sender: { user: "bob:chat.test", device_id: "3" },
      payload: { v: 1, type: "text", body: "hi" },
    });
    vi.mocked(rest.uploadBackup).mockImplementation(async (_api, _version, entries) => {
      if (entries.some((e) => e.message_id === "9")) throw new ApiError(409, "backup_version", "replaced");
    });
    await startWithBackup();
    await vi.waitFor(() => expect(uploadsOf("9")).toHaveLength(1));
    await vi.advanceTimersByTimeAsync(60_000);
    expect(uploadsOf("9")).toHaveLength(1);
  });

  it("splits a batch the server finds too large instead of dropping it", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    for (const id of ["9", "10", "11", "12"]) {
      disk.set(`${ACCOUNT}:msg:${channelKey}|${id}`, {
        sender: { user: "bob:chat.test", device_id: "3" },
        payload: { v: 1, type: "text", body: "hi" },
      });
    }
    vi.mocked(rest.uploadBackup).mockImplementation(async (_api, _version, entries) => {
      if (entries.length > 1) throw new ApiError(413, "payload_too_large", "too large");
    });
    await startWithBackup();
    await vi.advanceTimersByTimeAsync(60_000);
    for (const id of ["9", "10", "11", "12"]) {
      expect(uploadsOf(id).some(([, , entries]) => entries.length === 1)).toBe(true);
    }
  });

  describe("restoring history", () => {
    const channel = { key: channelKey, server: "chat.test", id: "5" };
    const missing = [{ id: "1", encrypted: { kind: "application" } } as unknown as Message];
    const entry = (id: number): BackupEntry => ({
      server: "chat.test",
      channel_id: "5",
      message_id: `${id}`,
      data: `sealed:${id}:${JSON.stringify({ sender: { user: "bob:chat.test", device_id: "3" }, payload: { v: 1, type: "text", body: `m${id}` } })}`,
    });
    const page = (from: number, n: number) => Array.from({ length: n }, (_, i) => entry(from - i));
    const restoreCalls = () =>
      vi.mocked(rest.backupEntries).mock.calls.filter(([, , channelId]) => channelId === "5");

    it("reads every page, not only the first ten", async () => {
      await startWithBackup();
      vi.mocked(rest.backupEntries).mockImplementation(async (_api, _server, channelId, before) => {
        if (channelId !== "5") return [];
        const top = before ? Number(before) - 1 : 6000;
        return page(top, Math.min(500, top));
      });
      e2ee.restoreHistory(channel, missing);
      await vi.waitFor(() => expect(e2ee.useE2ee.getState().decrypted["chat.test|1"]).toBeTruthy());
      expect(restoreCalls()).toHaveLength(13);
      // Done: no second pass.
      e2ee.restoreHistory(channel, [{ id: "6001", encrypted: { kind: "application" } } as unknown as Message]);
      expect(restoreCalls()).toHaveLength(13);
      expect(e2ee.useE2ee.getState().backupSearched[channelKey]).toBe(true);
    });

    it("marks a channel searched only after a complete pass", async () => {
      await startWithBackup();
      vi.mocked(rest.backupEntries).mockImplementation(async (_api, _server, channelId, before) => {
        if (channelId !== "5") return [];
        if (before) throw new TypeError("network error");
        return page(1000, 500);
      });
      e2ee.restoreHistory(channel, missing);
      await vi.waitFor(() => expect(restoreCalls()).toHaveLength(2));
      await vi.waitFor(() => expect(e2ee.useE2ee.getState().decrypted["chat.test|501"]).toBeTruthy());
      expect(e2ee.useE2ee.getState().backupSearched[channelKey]).toBeUndefined();
    });

    it("continues after a failed page instead of giving up", async () => {
      await startWithBackup();
      let fail = true;
      vi.mocked(rest.backupEntries).mockImplementation(async (_api, _server, channelId, before) => {
        if (channelId !== "5") return [];
        if (before && fail) throw new TypeError("network error");
        const top = before ? Number(before) - 1 : 1000;
        return page(top, Math.min(500, top));
      });
      e2ee.restoreHistory(channel, missing);
      await vi.waitFor(() => expect(restoreCalls()).toHaveLength(2));
      await vi.waitFor(() => expect(e2ee.useE2ee.getState().decrypted["chat.test|501"]).toBeTruthy());
      expect(e2ee.useE2ee.getState().decrypted["chat.test|1"]).toBeUndefined();

      // Not right away again, but after the retry delay, from where it stopped.
      fail = false;
      e2ee.restoreHistory(channel, missing);
      expect(restoreCalls()).toHaveLength(2);
      const now = Date.now();
      vi.spyOn(Date, "now").mockReturnValue(now + 31_000);
      e2ee.restoreHistory(channel, missing);
      await vi.waitFor(() => expect(e2ee.useE2ee.getState().decrypted["chat.test|1"]).toBeTruthy());
      expect(restoreCalls()[2]![3]).toBe("501");
      vi.mocked(Date.now).mockRestore();
    });

    it("retries a failed restore on its own after the delay", async () => {
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
      await startWithBackup();
      let fail = true;
      vi.mocked(rest.backupEntries).mockImplementation(async (_api, _server, channelId) => {
        if (channelId !== "5") return [];
        if (fail) throw new TypeError("network error");
        return page(1, 1);
      });
      e2ee.restoreHistory(channel, missing);
      await vi.waitFor(() => expect(restoreCalls()).toHaveLength(1));
      fail = false;
      await vi.advanceTimersByTimeAsync(31_000);
      await vi.waitFor(() => expect(e2ee.useE2ee.getState().decrypted["chat.test|1"]).toBeTruthy());
      expect(restoreCalls()).toHaveLength(2);
    });
  });
});
