import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ApiError, type ApiClient } from "../api/client";
import type { BackupEntry, Device, Message, ServerEvent, User } from "../api/types";
import { useChat, type ChannelEntry } from "./chat";

// ------------------------------------------------------------------ mocks

/** Survives `stopE2ee` + `startE2ee`, like IndexedDB across reloads. */
const disk = new Map<string, unknown>();
/** Entries (by name, without the account) whose writes fail. */
const broken = vi.hoisted(() => ({ writes: null as RegExp | null, servers: new Set<string>(), storage: false }));
const failWrite = (name: string) => {
  if (broken.writes?.test(name)) throw new DOMException("disk full", "QuotaExceededError");
};

vi.mock("../e2ee/storage", () => {
  class SecureStore {
    constructor(private readonly scope: string) {}
    static async open(account: string) {
      if (broken.storage) throw new StorageUnavailable("no storage");
      return new SecureStore(`${account}:`);
    }
    async getBytes(name: string) {
      return (disk.get(this.scope + name) as Uint8Array | undefined) ?? null;
    }
    async putBytes(name: string, bytes: Uint8Array) {
      failWrite(name);
      disk.set(this.scope + name, bytes);
    }
    async get(name: string) {
      return disk.get(this.scope + name) ?? null;
    }
    async put(name: string, value: unknown) {
      failWrite(name);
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
  class StorageUnavailable extends Error {}
  return { SecureStore, StorageUnavailable };
});

vi.mock("../api/discovery", () => ({
  fetchWellKnown: async (url: string) => {
    if (broken.servers.has(new URL(url).host)) throw new TypeError("network error");
    return { server_name: new URL(url).host, signing_keys: [] };
  },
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
  groupState: vi.fn(),
  submitCommit: vi.fn(),
  messagesAfter: vi.fn(),
  commitsAfter: vi.fn(),
  commitOfEpoch: vi.fn(),
  deleteWelcome: vi.fn(async () => {}),
  deleteBackupEntries: vi.fn(async () => {}),
  sendEncrypted: vi.fn(),
  deletedMessages: vi.fn(async () => []),
  channelDevices: vi.fn(async () => []),
  channelDeviceQuery: vi.fn(),
  claimKeyPackages: vi.fn(async () => []),
}));

const rest = await import("../api/e2ee");
const e2ee = await import("./e2ee");

interface Ref {
  user: string;
  device_id: string;
}
/** What the fake device "encrypts": MLS messages in the clear. */
interface Wire {
  op: "commit" | "app";
  from: Ref;
  epoch: number;
  add?: Ref[];
  remove?: Ref[];
  body?: string;
  /** Checking the message needs this server's keys. */
  needs?: string;
}
interface FakeGroup {
  epoch: number;
  members: Ref[];
  pending: Wire | null;
  used: string[];
}
const keyFor = (d: Ref) => `key${d.user}${d.device_id}`.replace(/[^a-z0-9]/g, "");
const sameRef = (a: Ref, b: Ref) => a.user === b.user && a.device_id === b.device_id;

/** A stand-in for the WebAssembly device: a key, a certificate, one group. */
class FakeDevice {
  group: FakeGroup | null = null;
  constructor(
    public key: string,
    public cert: { payload: string; signature: string } | null = null,
  ) {}
  static generate() {
    return new FakeDevice(`key${++generated}`);
  }
  static importState(bytes: Uint8Array) {
    const s = JSON.parse(new TextDecoder().decode(bytes)) as Pick<FakeDevice, "key" | "cert" | "group">;
    const device = new FakeDevice(s.key, s.cert);
    device.group = s.group;
    return device;
  }
  exportState() {
    return new TextEncoder().encode(JSON.stringify({ key: this.key, cert: this.cert, group: this.group }));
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

  private get mine() {
    return JSON.parse(this.me()!) as Ref;
  }
  private commit(wire: Partial<Wire>) {
    this.group!.pending = { op: "commit", from: this.mine, epoch: this.group!.epoch, ...wire };
    return JSON.stringify({ epoch: this.group!.epoch, commit: JSON.stringify(this.group!.pending) });
  }
  hasGroup() {
    return this.group !== null;
  }
  epoch() {
    return this.group!.epoch;
  }
  members() {
    return JSON.stringify(this.group!.members);
  }
  memberKeys() {
    return JSON.stringify(
      this.group!.members.map((m) => ({ ...m, signature_key: sameRef(m, this.mine) ? this.key : keyFor(m) })),
    );
  }
  outsiders(_gid: string, trust: string) {
    const { participants } = JSON.parse(trust) as { participants: string[] };
    return JSON.stringify(this.group!.members.filter((m) => !participants.includes(m.user)));
  }
  joinExternal(_gid: string, info: string) {
    joins++;
    const { epoch, members } = JSON.parse(info) as { epoch: number; members: Ref[] };
    this.group = { epoch, members: members.filter((m) => !sameRef(m, this.mine)), pending: null, used: [] };
    return this.commit({ add: [this.mine] });
  }
  createGroup() {
    this.group = { epoch: 0, members: [this.mine], pending: null, used: [] };
    return this.commit({});
  }
  joinWelcome(_gid: string, welcome: string) {
    this.group = JSON.parse(welcome) as FakeGroup;
  }
  removeMembers(_gid: string, devices: string) {
    return this.commit({ remove: JSON.parse(devices) as Ref[] });
  }
  addMembers(_gid: string, claimed: string) {
    return this.commit({ add: JSON.parse(claimed) as Ref[] });
  }
  credentialOutdated() {
    return false;
  }
  hasPendingCommit() {
    return this.group!.pending !== null;
  }
  discardPending() {
    this.group!.pending = null;
  }
  mergePending() {
    this.apply(this.group!.pending!);
  }
  deleteGroup() {
    this.group = null;
  }
  private apply(w: Wire) {
    const g = this.group!;
    g.members = [...g.members.filter((m) => !w.remove?.some((r) => sameRef(r, m))), ...(w.add ?? [])];
    g.epoch++;
    g.pending = null;
  }
  encrypt(_gid: string, body: string) {
    if (this.group!.pending) throw new Error("pending_commit: a commit is pending");
    return JSON.stringify({ data: JSON.stringify({ op: "app", from: this.mine, epoch: this.group!.epoch, body }) });
  }
  process(_gid: string, data: string, trust: string) {
    const g = this.group!;
    const w = JSON.parse(data) as Wire;
    if (w.op === "commit" && w.epoch < g.epoch) return JSON.stringify({ kind: "stale" });
    const { server_keys } = JSON.parse(trust) as { server_keys: Record<string, unknown> };
    if (w.needs && !server_keys[w.needs]) {
      throw new Error(`unknown_server_key: unknown signing key of server ${w.needs}`);
    }
    const own = sameRef(w.from, this.mine);
    if (w.op === "commit") {
      if (w.epoch !== g.epoch || (own && !g.pending)) throw new Error("mls: can't follow");
      this.apply(w);
      return JSON.stringify({ kind: "commit", added: w.add ?? [] });
    }
    if (own) return JSON.stringify({ kind: "own" });
    if (g.used.includes(data)) throw new Error("mls: secret reuse");
    g.used.push(data);
    return JSON.stringify({ kind: "application", sender: w.from, plaintext: w.body });
  }
}
/** External joins so far. */
let joins = 0;
let generated = 0;

const wasm = {
  E2eeDevice: FakeDevice,
  recoveryKeyCheck: (key: string) => `check:${key}`,
  backupOpen: (_key: string, _server: string, _channel: string, _id: string, data: string) => {
    if (!data.startsWith("sealed:")) throw new Error("bad entry");
    return data.slice(data.indexOf(":", 7) + 1);
  },
  frankingTag: (key: string) => `tag:${key}`,
  groupId: (server: string, id: string) => `${server}/${id}`,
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
  joins = 0;
  broken.writes = null;
  broken.servers.clear();
  broken.storage = false;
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

  it("doesn't register a device it can't store", async () => {
    vi.spyOn(console, "warn").mockImplementationOnce(() => {});
    broken.storage = true;
    await e2ee.startE2ee(home, ACCOUNT);
    expect(e2ee.useE2ee.getState()).toMatchObject({ status: "error", error: "storage_unavailable" });
    expect(rest.registerDevice).not.toHaveBeenCalled();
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

  it("continues an upload the app was closed during", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    disk.set(`${ACCOUNT}:msg:${channelKey}|9`, {
      sender: { user: "bob:chat.test", device_id: "3" },
      payload: { v: 1, type: "text", body: "hi" },
    });
    vi.mocked(rest.uploadBackup).mockRejectedValue(new TypeError("network error"));
    await startWithBackup();
    await vi.waitFor(() => expect(uploadsOf("9")).toHaveLength(1));
    await e2ee.stopE2ee(false);

    vi.mocked(rest.uploadBackup).mockReset().mockResolvedValue(undefined as never);
    vi.mocked(rest.getBackup).mockResolvedValue({ version: "7", key_check: "check:recovery", created_at: "" } as never);
    await e2ee.startE2ee(home, ACCOUNT);
    await vi.waitFor(() => expect(uploadsOf("9")).toHaveLength(1));
    await vi.waitFor(() => expect(disk.has(`${ACCOUNT}:backfilling`)).toBe(false));
  });

  it("deletes a message from the backup that was deleted during its upload", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    disk.set(`${ACCOUNT}:msg:${channelKey}|9`, {
      sender: { user: "bob:chat.test", device_id: "3" },
      payload: { v: 1, type: "text", body: "hi" },
    });
    let fail: (err: Error) => void = () => {};
    vi.mocked(rest.uploadBackup).mockImplementation((_api, _version, entries) =>
      entries.some((e) => e.message_id === "9") ? new Promise((_, reject) => (fail = reject)) : Promise.resolve(),
    );
    vi.mocked(rest.deleteBackupEntries).mockRejectedValueOnce(new TypeError("network error"));
    useChat.setState({
      dms: { [channelKey]: { key: channelKey, server: "chat.test", id: "5", kind: "dm", encrypted: true } as ChannelEntry },
    });
    await startWithBackup();
    await vi.waitFor(() => expect(uploadsOf("9")).toHaveLength(1));
    e2ee.handleE2eeEvent("chat.test", { t: "MESSAGE_DELETE", d: { id: "9", channel_id: "5" } } as ServerEvent);
    await vi.waitFor(() => expect(disk.has(`${ACCOUNT}:forget:msg:${channelKey}|9`)).toBe(true));
    expect(rest.deleteBackupEntries).not.toHaveBeenCalled();
    fail(new TypeError("network error"));
    await vi.waitFor(() => expect(rest.deleteBackupEntries).toHaveBeenCalledTimes(1));
    await vi.advanceTimersByTimeAsync(61_000);
    expect(uploadsOf("9")).toHaveLength(1);
    expect(rest.deleteBackupEntries).toHaveBeenCalledTimes(2);
    await vi.waitFor(() => expect(disk.has(`${ACCOUNT}:forget:msg:${channelKey}|9`)).toBe(false));
    useChat.setState({ dms: {} });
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

  it("says when the backup is full, and when it no longer is", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    // More than one batch: the rest isn't tried once the backup is full.
    for (let id = 100; id < 250; id++) {
      disk.set(`${ACCOUNT}:msg:${channelKey}|${id}`, {
        sender: { user: "bob:chat.test", device_id: "3" },
        payload: { v: 1, type: "text", body: "hi" },
      });
    }
    let refused = 0;
    vi.mocked(rest.uploadBackup).mockImplementation(async (_api, _version, entries) => {
      if (entries.length < 100) return;
      refused++;
      throw new ApiError(409, "backup_full", "full");
    });
    const full = () => e2ee.useE2ee.getState().backup.full;
    await startWithBackup();
    await vi.waitFor(() => expect(full()).toBe(true));
    await vi.advanceTimersByTimeAsync(60_000);
    expect(refused).toBe(1);
    expect(full()).toBe(true);

    vi.mocked(rest.uploadBackup).mockImplementation(async () => {});
    await e2ee.setupBackup();
    await vi.waitFor(() => expect(uploadsOf("249")).not.toHaveLength(0));
    expect(full()).toBeFalsy();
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

describe("following a channel", () => {
  const BOB: Ref = { user: "bob:bob.test", device_id: "31" };
  const CAROL: Ref = { user: "carol:carol.test", device_id: "41" };
  const channel = {
    key: "chat.test|5",
    server: "chat.test",
    id: "5",
    kind: "dm" as const,
    encrypted: true,
    recipients: [{ handle: ACCOUNT }, { handle: BOB.user }] as User[],
  };
  /** The hosting server: its log, and the group after the last commit. */
  let log: Message[];
  let group: { epoch: number; members: Ref[] };

  const append = (w: Wire, tag?: string) => {
    const message = {
      id: `${100 + log.length}`,
      channel_id: "5",
      author: { id: "1", handle: w.from.user },
      encrypted: {
        kind: w.op === "commit" ? "commit" : "application",
        epoch: w.epoch,
        data: JSON.stringify(w),
        franking_tag: tag,
      },
    } as unknown as Message;
    log.push(message);
    if (w.op === "commit") {
      group.members = [
        ...group.members.filter((m) => !w.remove?.some((r) => sameRef(r, m))),
        ...(w.add ?? []).filter((a) => !group.members.some((m) => sameRef(m, a))),
      ];
      group.epoch++;
    }
    return message;
  };
  const says = (from: Ref, body: string, more: Partial<Wire> = {}) =>
    append({ op: "app", from, epoch: group.epoch, body: JSON.stringify({ v: 1, type: "text", body }), ...more });
  const commits = (from: Ref, more: Partial<Wire>) => append({ op: "commit", from, epoch: group.epoch, ...more });
  const textOf = (m: Message) => e2ee.useE2ee.getState().decrypted[`chat.test|${m.id}`]?.payload?.body;
  const statusOf = () => e2ee.useE2ee.getState().channels[channel.key]?.status;
  const accept = async (_api: ApiClient, _id: string, body: { commit: string }) => {
    const w = JSON.parse(body.commit) as Wire;
    if (w.epoch !== group.epoch) throw new ApiError(409, "stale_epoch", "stale");
    return { message_id: append(w).id, epoch: group.epoch };
  };
  const storedDevice = () =>
    JSON.parse(new TextDecoder().decode(disk.get(`${ACCOUNT}:device`) as Uint8Array)) as { group: FakeGroup };

  beforeEach(async () => {
    log = [];
    group = { epoch: 1, members: [BOB] };
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    vi.spyOn(console, "warn").mockImplementation(() => {});
    vi.spyOn(console, "error").mockImplementation(() => {});
    useChat.setState({ dms: { [channel.key]: channel as unknown as ChannelEntry } });
    e2ee.setClientLookup(() => ({ "chat.test": {} as ApiClient }));
    vi.mocked(rest.groupState).mockImplementation(
      async () => ({ group_id: "", epoch: group.epoch, group_info: JSON.stringify(group) }) as never,
    );
    vi.mocked(rest.submitCommit).mockImplementation(accept as never);
    vi.mocked(rest.messagesAfter).mockImplementation(async (_api, _id, after) =>
      log.filter((m) => BigInt(m.id) > BigInt(after)).slice(0, 100),
    );
    vi.mocked(rest.channelDeviceQuery).mockResolvedValue({ devices: [], answered: [] });
    vi.mocked(rest.sendEncrypted).mockImplementation(async (...args) => deliver(...args));
    vi.mocked(rest.commitOfEpoch).mockImplementation(async (_api, _id, epoch) =>
      log.find((m) => m.encrypted?.kind === "commit" && m.encrypted.epoch === epoch),
    );
  });

  afterEach(() => {
    e2ee.setClientLookup(() => ({}));
    useChat.setState({ dms: {} });
    vi.mocked(console.warn).mockRestore();
    vi.mocked(console.error).mockRestore();
  });

  /** Stores a message once per nonce, like the server. */
  const nonces = new Map<string, Message>();
  const deliver = (...[, , data, , nonce, , , tag]: Parameters<typeof rest.sendEncrypted>) => {
    const message = nonces.get(nonce) ?? append(JSON.parse(data) as Wire, tag);
    nonces.set(nonce, message);
    return message;
  };

  const open = async () => {
    await e2ee.startE2ee(home, ACCOUNT);
    await e2ee.openEncryptedChannel(channel);
    expect(statusOf()).toBe("ready");
    expect(joins).toBe(1);
  };
  const receive = (m: Message) => e2ee.handleE2eeEvent("chat.test", { t: "MESSAGE_CREATE", d: m } as ServerEvent);
  const text = { v: 1, type: "text", body: "hello" } as const;

  it("opens while a participant's home server is down", async () => {
    broken.servers.add("bob.test");
    await open();
    const m = says(BOB, "hi");
    receive(m);
    await vi.waitFor(() => expect(textOf(m)).toBe("hi"));
  });

  it("keeps a sent message whose answer got lost", async () => {
    await open();
    vi.mocked(rest.sendEncrypted).mockImplementationOnce(async (...args) => {
      deliver(...args);
      throw new TypeError("network error");
    });
    await expect(e2ee.sendEncrypted(channel, text, [], "n1")).rejects.toThrow("network error");
    await e2ee.stopE2ee(false);
    await e2ee.startE2ee(home, ACCOUNT);
    await e2ee.openEncryptedChannel(channel);
    expect(textOf(log.at(-1)!)).toBe("hello");
    await vi.waitFor(() => expect([...disk.keys()].filter((k) => k.includes(":outbox:"))).toEqual([]));
  });

  it("repeats a message with the same franking key", async () => {
    await open();
    vi.mocked(rest.sendEncrypted).mockImplementationOnce(async (...args) => {
      deliver(...args);
      throw new TypeError("network error");
    });
    await expect(e2ee.sendEncrypted(channel, text, [], "n2")).rejects.toThrow("network error");
    const sent = await e2ee.sendEncrypted(channel, text, [], "n2");
    expect(e2ee.useE2ee.getState().decrypted[`chat.test|${sent.id}`]?.franking).toBe(sent.encrypted!.franking_tag);
  });

  it("refuses a text recipients would drop", async () => {
    await open();
    await expect(e2ee.sendEncrypted(channel, { v: 1, type: "text", body: "x".repeat(4001) })).rejects.toMatchObject({
      code: "invalid_content",
    });
    expect(rest.sendEncrypted).not.toHaveBeenCalled();
  });

  it("stays in the group when the answer to its join got lost", async () => {
    vi.mocked(rest.submitCommit).mockImplementationOnce((async (...args: Parameters<typeof accept>) => {
      await accept(...args);
      throw new TypeError("network error");
    }) as never);
    await e2ee.startE2ee(home, ACCOUNT);
    await e2ee.openEncryptedChannel(channel);
    expect(statusOf()).toBe("error");
    const m = says(BOB, "welcome");
    await vi.advanceTimersByTimeAsync(5000);
    await vi.waitFor(() => expect(textOf(m)).toBe("welcome"));
    expect(joins).toBe(1);
  });

  it("uses the winner's welcome after losing the race to create the group", async () => {
    vi.mocked(rest.groupState).mockResolvedValueOnce({ group_id: "", epoch: null, group_info: null } as never);
    let m: Message | null = null;
    vi.mocked(rest.submitCommit).mockImplementationOnce(async () => {
      group = { epoch: 0, members: [BOB] };
      const commit = commits(BOB, { add: [{ user: ACCOUNT, device_id: "1" }] });
      const welcome = JSON.stringify({ ...group, pending: null, used: [] });
      vi.mocked(rest.listWelcomes).mockResolvedValueOnce([
        { id: "1", channel_id: "5", commit_message_id: commit.id, welcome },
      ] as never);
      m = says(BOB, "first");
      throw new ApiError(409, "stale_epoch", "stale");
    });
    await e2ee.startE2ee(home, ACCOUNT);
    await e2ee.openEncryptedChannel(channel);
    expect(textOf(m!)).toBe("first");
    expect(joins).toBe(0);
  });

  it("catches up on a commit whose event never came", async () => {
    await open();
    commits(BOB, {});
    const m = says(BOB, "after the commit");
    receive(m);
    await vi.waitFor(() => expect(textOf(m)).toBe("after the commit"));
    expect(storedDevice().group.epoch).toBe(group.epoch);
    expect(joins).toBe(1);
  });

  it("follows the group without READ_HISTORY", async () => {
    vi.mocked(rest.messagesAfter).mockRejectedValue(new ApiError(403, "forbidden", ""));
    vi.mocked(rest.commitsAfter).mockImplementation(async (_api, _id, after) =>
      log.filter((m) => BigInt(m.id) > BigInt(after) && m.encrypted?.kind === "commit"),
    );
    await open();
    await e2ee.stopE2ee(false);
    commits(BOB, {});
    await e2ee.startE2ee(home, ACCOUNT);
    await e2ee.openEncryptedChannel(channel);
    const m = says(BOB, "after the commit");
    receive(m);
    await vi.waitFor(() => expect(textOf(m)).toBe("after the commit"));
    expect(joins).toBe(1);
  });

  it("uses the last known keys of a server that is down", async () => {
    await open();
    await e2ee.stopE2ee(false);
    broken.servers.add("bob.test");
    const m = says(BOB, "hi", { needs: "bob.test" });
    await e2ee.startE2ee(home, ACCOUNT);
    await e2ee.openEncryptedChannel(channel);
    expect(textOf(m)).toBe("hi");
  });

  it("waits for the keys to check a commit instead of leaving the group", async () => {
    await open();
    broken.servers.add("carol.test");
    const commit = commits(BOB, { needs: "carol.test" });
    const m = says(BOB, "after the commit");
    receive(commit);
    receive(m);
    await vi.waitFor(() => expect(e2ee.isLive(channel.key)).toBe(false));
    expect(textOf(m)).toBeUndefined();

    // It catches up by itself once the server is back.
    broken.servers.clear();
    vi.spyOn(Date, "now").mockReturnValue(Date.now() + 20_000);
    await vi.advanceTimersByTimeAsync(5000);
    await vi.waitFor(() => expect(textOf(m)).toBe("after the commit"));
    vi.mocked(Date.now).mockRestore();
    expect(joins).toBe(1);
  });

  it("joins again when a commit can't be followed", async () => {
    await open();
    receive(commits(BOB, { epoch: 99 }));
    await vi.waitFor(() => expect(joins).toBe(2));
    await vi.waitFor(() => expect(statusOf()).toBe("ready"));
  });

  it("doesn't wait for the server of someone who left", async () => {
    await open();
    broken.servers.add("carol.test");
    const lost = says(CAROL, "bye", { needs: "carol.test" });
    const m = says(BOB, "hi");
    receive(lost);
    receive(m);
    await vi.waitFor(() => expect(textOf(m)).toBe("hi"));
    expect(e2ee.useE2ee.getState().decrypted[`chat.test|${lost.id}`]?.error).toBe("unknown_server_key");
  });

  it("removes someone who isn't a participant before sending", async () => {
    await open();
    receive(commits(BOB, { add: [CAROL] }));
    await e2ee.sendEncrypted(channel, text);
    expect(group.members).not.toContainEqual(CAROL);
    const [removal, message] = log.slice(-2).map((m) => JSON.parse(m.encrypted!.data) as Wire);
    expect(removal!.remove).toEqual([CAROL]);
    expect(message!.op).toBe("app");
    expect(message!.epoch).toBe(group.epoch);
  });

  it("shows a device in the group that the server doesn't list", async () => {
    await open();
    const hidden = { user: BOB.user, device_id: "99" };
    e2ee.useE2ee.setState({ verified: { [BOB.user]: [keyFor(BOB)] } });
    vi.mocked(rest.channelDevices).mockRejectedValue(new TypeError("network error"));
    receive(commits(BOB, { add: [hidden] }));
    const keys = () => e2ee.useE2ee.getState().channelKeys[channel.key]?.[BOB.user];
    await vi.waitFor(() => expect(keys()).toContain(keyFor(hidden)));
    vi.mocked(rest.channelDevices).mockResolvedValue([]);
    const list = await e2ee.channelDeviceList(channel);
    expect(list.map((d) => d.device_id)).toContain("99");
  });

  it("removes a device of my account my home server doesn't know", async () => {
    await open();
    const rogue = { user: ACCOUNT, device_id: "99" };
    receive(commits(BOB, { add: [rogue, CAROL] }));
    await e2ee.sendEncrypted(channel, text);
    expect(group.members).not.toContainEqual(rogue);
    expect(group.members.some((m) => m.user === ACCOUNT)).toBe(true);
  });

  it("applies a commit the server took although its answer got lost", async () => {
    await open();
    receive(commits(BOB, { add: [CAROL] }));
    vi.mocked(rest.submitCommit).mockImplementationOnce((async (...args: Parameters<typeof accept>) => {
      await accept(...args);
      throw new TypeError("network error");
    }) as never);
    await expect(e2ee.sendEncrypted(channel, text)).rejects.toThrow("network error");
    await e2ee.sendEncrypted(channel, text);
    expect(storedDevice().group.epoch).toBe(group.epoch);
    expect((JSON.parse(log.at(-1)!.encrypted!.data) as Wire).epoch).toBe(group.epoch);
    expect(joins).toBe(1);
  });

  it("repeats a commit that never reached the server", async () => {
    await open();
    receive(commits(BOB, { add: [CAROL] }));
    vi.mocked(rest.submitCommit).mockRejectedValueOnce(new TypeError("network error"));
    await expect(e2ee.sendEncrypted(channel, text)).rejects.toThrow("network error");
    expect(group.members).toContainEqual(CAROL);
    await e2ee.sendEncrypted(channel, text);
    expect(group.members).not.toContainEqual(CAROL);
    expect(joins).toBe(1);
  });

  it("sends nothing when the device state can't be stored", async () => {
    await open();
    broken.writes = /^device$/;
    await expect(e2ee.sendEncrypted(channel, text)).rejects.toThrow("disk full");
    expect(rest.sendEncrypted).not.toHaveBeenCalled();
    broken.writes = null;
    await e2ee.sendEncrypted(channel, text);
    expect(rest.sendEncrypted).toHaveBeenCalledTimes(1);
  });

  it("keeps the old device state until decrypted messages are stored", async () => {
    await open();
    const cursor = disk.get(`${ACCOUNT}:cursor:${channel.key}`);
    broken.writes = /^msg:/;
    const m = says(BOB, "hi");
    receive(m);
    await vi.waitFor(() => expect(e2ee.isLive(channel.key)).toBe(false));
    // After a crash now, the message could still be decrypted.
    expect(storedDevice().group.used).toEqual([]);
    expect(disk.get(`${ACCOUNT}:cursor:${channel.key}`)).toBe(cursor);

    broken.writes = null;
    await vi.advanceTimersByTimeAsync(5000);
    await vi.waitFor(() => expect(disk.get(`${ACCOUNT}:cursor:${channel.key}`)).toBe(m.id));
    expect(disk.get(`${ACCOUNT}:msg:${channel.key}|${m.id}`)).toMatchObject({ payload: { body: "hi" } });
    expect(storedDevice().group.used).toHaveLength(1);
  });
});
