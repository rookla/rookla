// End-to-end encryption for DMs (MLS via the rookla-e2ee WebAssembly
// module). See docs/PROTOCOL.md, "End-to-end encryption".
//
// One MLS "device" per browser profile and account. All MLS work on a
// channel runs in a per-channel queue, so commits and messages are always
// processed in server order. The device state is written to (encrypted)
// IndexedDB *before* anything derived from it leaves the browser: a crash
// must never cause the same MLS key to be used twice.
//
// Only one tab may use the device at a time (Web Lock); other tabs show
// encrypted DMs as locked.

import { create } from "zustand";

import { ApiError, type ApiClient } from "../api/client";
import { fetchWellKnown } from "../api/discovery";
import * as rest from "../api/e2ee";
import type { BackupEntry, BackupInfo, Device, DeviceRef, Id, Message, PublicDevice, ServerEvent, User } from "../api/types";
import { decodePayload, encodePayload, fitPayload, type Decrypted, type Payload } from "../e2ee/payload";
import { verificationStatus } from "../e2ee/safety";
import {
  emptyTrust,
  mergeTrust,
  parseTrust,
  sameTrust,
  TRUST_SLOT,
  verifiedKeys,
  type TrustDoc,
} from "../e2ee/trust";
import { SecureStore, StorageUnavailable } from "../e2ee/storage";
import { keyOf, useChat, type ChannelEntry, type Key } from "./chat";
import { applyPatch, diffState, TabLink, type StatePatch } from "./e2eeTabs";

/** What E2EE needs to know about a channel. */
export type ChannelEntryLike = Pick<ChannelEntry, "key" | "server" | "id"> & {
  kind?: ChannelEntry["kind"];
  recipients?: User[];
};

/** Devices in the group of an encrypted guild channel (server limit). */
const CHANNEL_DEVICES_MAX = 200;

const isDm = (channel: ChannelEntryLike) => channel.kind === undefined || channel.kind === "dm";

/** Finds a DM or guild channel in the chat store. */
export function findChannel(server: string, channelId: Id): ChannelEntry | undefined {
  const s = useChat.getState();
  const key = keyOf(server, channelId);
  if (s.dms[key]) return s.dms[key];
  for (const g of Object.values(s.guilds)) {
    if (g.server !== server) continue;
    const c = g.channels.find((x) => x.key === key);
    if (c) return c;
  }
  return undefined;
}

function findChannelByKey(key: Key): ChannelEntry | undefined {
  const i = key.lastIndexOf("|");
  return findChannel(key.slice(0, i), key.slice(i + 1));
}

type Wasm = typeof import("../e2ee/pkg/rookla_e2ee.js");
type WasmDevice = import("../e2ee/pkg/rookla_e2ee.js").E2eeDevice;

let loadWasm: () => Promise<Wasm> = async () => {
  const mod = await import("../e2ee/pkg/rookla_e2ee.js");
  await mod.default();
  return mod;
};

/** Tests replace the WebAssembly module loader. */
export function setWasmLoader(loader: () => Promise<Wasm>) {
  loadWasm = loader;
}

/**
 * `unsupported`: the browser has no Web Locks, so tabs can't agree on which
 * one runs the device; running it in several would corrupt its state.
 */
export type E2eeStatus = "off" | "starting" | "ready" | "locked" | "unsupported" | "error";
export type ChannelStatus = "setup" | "ready" | "error";

export interface DeviceInfo {
  id: Id;
  name: string;
  fingerprint: string;
}

interface E2eeState {
  status: E2eeStatus;
  error: string | null;
  device: DeviceInfo | null;
  /** Decrypted messages by `server|messageId`. */
  decrypted: Record<Key, Decrypted>;
  /** Setup state of encrypted channels by channel key. */
  channels: Record<Key, { status: ChannelStatus; error?: string; joinedAt?: Id }>;
  /** `full`: the server refused the last upload because of the quota. */
  backup: { info: BackupInfo | null; hasKey: boolean; full?: boolean };
  /** Signature keys the user verified, by contact handle. */
  verified: Record<string, string[]>;
  /** Current device signature keys per channel, by user handle. */
  channelKeys: Record<Key, Record<string, string[]>>;
  /** Devices of my own account that I haven't acknowledged. */
  ownUnknown: Device[];
  /** MLS epoch of each joined channel group, by channel key (calls re-key on change). */
  epochs: Record<Key, number>;
  /** Channels whose key backup was searched completely, by channel key. */
  backupSearched: Record<Key, true>;
}

const initial: E2eeState = {
  status: "off",
  error: null,
  device: null,
  decrypted: {},
  channels: {},
  backup: { info: null, hasKey: false },
  verified: {},
  channelKeys: {},
  ownUnknown: [],
  epochs: {},
  backupSearched: {},
};

export const useE2ee = create<E2eeState>(() => initial);

// --------------------------------------------------------------- context

interface Context {
  account: string;
  home: ApiClient;
  wasm: Wasm;
  store: SecureStore;
  device: WasmDevice;
  me: DeviceRef;
  recoveryKey: string | null;
  release: () => void;
  /** Verified contacts and acknowledged own devices. */
  trust: TrustDoc;
}

let ctx: Context | null = null;
let starting: Promise<void> | null = null;

/** Error codes thrown by the WebAssembly module look like `code: message`. */
export function wasmCode(err: unknown): string {
  const text = err instanceof Error ? err.message : String(err);
  const m = /^([a-z_]+):/.exec(text);
  return m?.[1] ?? "mls";
}

/** Waiting for something that may work later: stop here and try again. */
class Interrupted extends Error {}

/** Whether the same work may succeed later (network, server or storage trouble). */
function retryable(err: unknown): boolean {
  if (err instanceof ApiError) return err.status === 0 || err.status === 408 || err.status === 429 || err.status >= 500;
  return (
    err instanceof Interrupted ||
    err instanceof TypeError ||
    err instanceof SyntaxError ||
    (typeof DOMException !== "undefined" && err instanceof DOMException)
  );
}

const KEY_PACKAGE_TARGET = 30;
const KEY_PACKAGE_REFILL = 10;
/** The last-resort key package is replaced this often. */
const LAST_RESORT_ROTATE_MS = 7 * 24 * 60 * 60 * 1000;
/**
 * Private parts of key packages are dropped after this long (seconds).
 * Servers stop handing packages out after 60 days; a welcome that arrives
 * even later fails and the device joins by external commit instead.
 */
const KEY_PACKAGE_KEEP_S = 90 * 24 * 60 * 60;
/** How often key packages are checked while running. */
const KEY_PACKAGE_CHECK_MS = 6 * 60 * 60 * 1000;
const PAGE = 100;

export function groupIdOf(wasm: Wasm, channel: ChannelEntryLike): string {
  return wasm.groupId(channel.server, channel.id, isDm(channel));
}

function serverOfHandle(handle: string): string {
  return handle.slice(handle.indexOf(":") + 1);
}

/** A short human-comparable fingerprint of a signature key. */
export async function fingerprint(signatureKey: string): Promise<string> {
  const b64 = signatureKey.replace(/-/g, "+").replace(/_/g, "/");
  const bytes = Uint8Array.from(atob(b64 + "=".repeat((4 - (b64.length % 4)) % 4)), (c) => c.charCodeAt(0));
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  const hex = [...digest.slice(0, 16)].map((b) => b.toString(16).padStart(2, "0")).join("");
  return hex.match(/.{4}/g)!.join(" ").toUpperCase();
}

function deviceName(): string {
  const ua = typeof navigator === "undefined" ? "" : navigator.userAgent;
  const app = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window ? "Rookla Desktop" : null;
  const browser = /Edg\//.test(ua)
    ? "Edge"
    : /Firefox\//.test(ua)
      ? "Firefox"
      : /Chrome\//.test(ua)
        ? "Chrome"
        : /Safari\//.test(ua)
          ? "Safari"
          : "Browser";
  const os = /Windows/.test(ua)
    ? "Windows"
    : /Mac OS/.test(ua)
      ? "macOS"
      : /Android/.test(ua)
        ? "Android"
        : /iPhone|iPad/.test(ua)
          ? "iOS"
          : /Linux/.test(ua)
            ? "Linux"
            : "";
  return [app ?? browser, os].filter(Boolean).join(" · ");
}

// ------------------------------------------------------------ persistence

let writing: Promise<void> = Promise.resolve();
/** Decrypted messages that aren't in the local store yet, by entry name. */
const unsaved = new Map<string, Decrypted>();

/** Runs `task` after all earlier writes; fails if the task does. */
function write(task: () => Promise<void>): Promise<void> {
  const done = writing.then(task);
  writing = done.catch(() => {});
  return done;
}

async function saveMessages(store: SecureStore, values: [string, Decrypted][]) {
  await Promise.all(
    values.map(async ([name, value]) => {
      await store.put(name, value);
      if (unsaved.get(name) === value) unsaved.delete(name);
    }),
  );
}

/**
 * Persists the device state; awaited before anything leaves the device.
 * Fails if it can't be stored: then nothing derived from it may be sent.
 * Decrypted messages are stored first, because the new state can't decrypt
 * them again.
 */
function persist(): Promise<void> {
  const c = ctx;
  if (!c) return Promise.resolve();
  const bytes = c.device.exportState();
  const values = [...unsaved];
  return write(async () => {
    await saveMessages(c.store, values);
    await c.store.putBytes("device", bytes);
  });
}

/** Stores decrypted messages now; what fails is retried with `persist`. */
function saveDecrypted(): Promise<void> {
  const c = ctx;
  if (!c || !unsaved.size) return Promise.resolve();
  const values = [...unsaved];
  return write(() => saveMessages(c.store, values)).catch((err) =>
    console.warn("[e2ee] storing messages failed", err),
  );
}

const cursorName = (key: Key) => `cursor:${key}`;
const msgName = (channelKey: Key, id: Id) => `msg:${channelKey}|${id}`;

async function getCursor(key: Key): Promise<Id | null> {
  return ctx ? ctx.store.get<Id>(cursorName(key)) : null;
}

async function setCursor(key: Key, id: Id): Promise<void> {
  await ctx?.store.put(cursorName(key), id);
}

const later = (a: Id, b: Id) => BigInt(a) > BigInt(b);

/**
 * Notes a decrypted message; the next `persist` stores it. With `batch`,
 * the caller shows the collected messages later (`showDecrypted`), as each
 * state update copies the whole map.
 */
function setDecrypted(channelKey: Key, server: string, id: Id, value: Decrypted, batch?: [Id, Decrypted][]) {
  unsaved.set(msgName(channelKey, id), value);
  if (batch) batch.push([id, value]);
  else showDecrypted(server, [[id, value]]);
}

function showDecrypted(server: string, values: [Id, Decrypted][]) {
  if (!values.length) return;
  useE2ee.setState((s) => {
    const decrypted = { ...s.decrypted };
    for (const [id, value] of values) decrypted[keyOf(server, id)] = value;
    return { decrypted };
  });
}

function setChannel(key: Key, status: ChannelStatus, error?: string) {
  useE2ee.setState((s) => ({ channels: { ...s.channels, [key]: { ...s.channels[key], status, error } } }));
}

/**
 * Forgets deleted messages: their local plaintext, queued and stored
 * backup copies. Edits are separate messages and are deleted with their
 * original by whoever deletes it (see `encryptedEditsOf`).
 */
async function purge(channel: ChannelEntryLike, ids: Id[]): Promise<void> {
  const c = ctx;
  if (!c || !ids.length) return;
  const gone = new Set(ids);
  useE2ee.setState((s) => {
    const decrypted = { ...s.decrypted };
    for (const id of gone) delete decrypted[keyOf(channel.server, id)];
    return { decrypted };
  });
  for (let i = pendingBackup.length - 1; i >= 0; i--) {
    const p = pendingBackup[i]!;
    if (p.channel.key === channel.key && gone.has(p.id)) pendingBackup.splice(i, 1);
  }
  const names = [...gone].map((id) => msgName(channel.key, id));
  for (const name of names) {
    unsaved.delete(name);
    // On its way into the backup right now: don't queue it again.
    if (backupWork.size) purged.add(name);
  }
  const backedUp = !!useE2ee.getState().backup.info;
  await write(async () => {
    for (const name of names) {
      // Noted first, so the backup's copy goes even if the app closes now.
      if (backedUp) await c.store.put(forgetMark(name), 1);
      await c.store.delete(backupMark(name));
      await c.store.delete(name);
    }
  });
  // Not awaited: an upload under way would hold up the channel.
  if (backedUp) void forgetBackedUp().catch((err) => console.warn("[e2ee] backup delete failed", err));
}

const tombstoneName = (key: Key) => `deleted:${key}`;
/** Channels whose deletions were caught up with since the last connect. */
const tombstonesChecked = new Set<Key>();

/** Drops local copies of messages deleted while this device was away. */
async function catchUpDeletions(channel: ChannelEntryLike): Promise<void> {
  const c = ctx;
  if (!c || tombstonesChecked.has(channel.key)) return;
  const api = clientFor(channel.server);
  let after = (await c.store.get<number>(tombstoneName(channel.key))) ?? 0;
  for (;;) {
    const page = await rest.deletedMessages(api, channel.id, after);
    if (!page.length) break;
    await purge(channel,page.map((t) => t.message_id));
    after = page[page.length - 1]!.id;
    await c.store.put(tombstoneName(channel.key), after);
    if (page.length < 500) break;
  }
  tombstonesChecked.add(channel.key);
}

/** Edits of an encrypted message this device knows of (to delete them along). */
export async function encryptedEditsOf(channel: ChannelEntryLike, messageId: Id): Promise<Id[]> {
  const remote = viaLeader<Id[]>("encryptedEditsOf", plain(channel), messageId);
  if (remote) return remote;
  const c = ctx;
  if (!c) return [];
  const rows = await c.store.list<Decrypted>(`msg:${channel.key}|`);
  return rows
    .filter(([, v]) => v.payload?.type === "edit" && v.payload.target === messageId)
    .map(([name]) => name.slice(name.lastIndexOf("|") + 1));
}

/** Remembers where this device joined a channel's group. */
async function setJoined(key: Key, id: Id) {
  useE2ee.setState((s) => ({
    channels: { ...s.channels, [key]: { status: "setup", ...s.channels[key], joinedAt: id } },
  }));
  await ctx?.store.put(`joined:${key}`, id);
}

const loadedCaches = new Set<Key>();

async function loadCache(channel: ChannelEntryLike) {
  if (!ctx || loadedCaches.has(channel.key)) return;
  loadedCaches.add(channel.key);
  const joined = await ctx.store.get<Id>(`joined:${channel.key}`);
  if (joined) {
    useE2ee.setState((s) => ({
      channels: { ...s.channels, [channel.key]: { status: "setup", ...s.channels[channel.key], joinedAt: joined } },
    }));
  }
  const rows = await ctx.store.list<Decrypted>(`msg:${channel.key}|`);
  if (!rows.length) return;
  useE2ee.setState((s) => {
    const decrypted = { ...s.decrypted };
    for (const [name, value] of rows) {
      const id = name.slice(name.lastIndexOf("|") + 1);
      decrypted[keyOf(channel.server, id)] ??= value;
    }
    return { decrypted };
  });
}

// ----------------------------------------------------------- server keys

/** `keys` is null if they were never fetched and can't be now. */
const keyCache = new Map<string, { at: number; failed: boolean; keys: Promise<unknown> }>();
const serverKeysName = (server: string) => `server-keys:${server}`;
/** Servers rotate their keys: refetch the discovery document now and then. */
const KEYS_TTL_MS = 10 * 60_000;
/** Keys used to check commits are at most this old. */
const COMMIT_KEYS_MAX_AGE_MS = 30_000;
/** A server that doesn't answer in time counts as unreachable... */
const KEYS_TIMEOUT_MS = 10_000;
/** ...and isn't asked again for this long. */
const KEYS_RETRY_MS = 15_000;
/** Scheme of the home server; other servers are reached the same way. */
let scheme = "https:";

/** Fetches a server's signing keys now. */
async function fetchServerKeys(server: string): Promise<unknown> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Interrupted(`${server} did not answer`)), KEYS_TIMEOUT_MS);
  });
  try {
    const doc = await Promise.race([fetchWellKnown(`${scheme}//${server}`), timeout]);
    if (doc.server_name.toLowerCase() !== server.toLowerCase()) throw new Error("server name mismatch");
    return doc.signing_keys;
  } finally {
    clearTimeout(timer);
  }
}

/**
 * A server's signing keys, at most `maxAgeMs` old (0 = fetch now). While
 * the server is unreachable, the keys it had when last seen; null if there
 * are none. So one server that is down doesn't block a channel.
 */
function serverKeys(server: string, maxAgeMs = KEYS_TTL_MS): Promise<unknown> {
  const cached = keyCache.get(server);
  if (cached && Date.now() - cached.at < (cached.failed ? KEYS_RETRY_MS : maxAgeMs)) return cached.keys;
  const store = ctx?.store;
  const entry = { at: Date.now(), failed: false, keys: Promise.resolve<unknown>(null) };
  entry.keys = fetchServerKeys(server).then(
    (keys) => {
      void store?.put(serverKeysName(server), keys).catch(() => {});
      return keys;
    },
    async (err) => {
      console.warn(`[e2ee] no current keys of ${server}`, err);
      entry.failed = true;
      entry.at = Date.now();
      return (await store?.get<unknown>(serverKeysName(server)).catch(() => null)) ?? null;
    },
  );
  keyCache.set(server, entry);
  return entry.keys;
}

/** Participants of guild channels (who can see them), briefly cached. */
const memberCache = new Map<Key, { at: number; list: Promise<string[]> }>();
const MEMBERS_TTL_MS = 30_000;

function invalidateMembers(key: Key) {
  memberCache.delete(key);
  reconciled.delete(key);
  membersChecked.delete(key);
}

async function participantsOf(channel: ChannelEntryLike): Promise<string[]> {
  if (isDm(channel)) return (channel.recipients ?? []).map((u) => u.handle);
  const cached = memberCache.get(channel.key);
  if (cached && Date.now() - cached.at < MEMBERS_TTL_MS) return cached.list;
  const list = rest.channelMembers(clientFor(channel.server), channel.id);
  list.catch(() => memberCache.delete(channel.key));
  memberCache.set(channel.key, { at: Date.now(), list });
  return list;
}

interface Trust {
  participants: Set<string>;
  /** Servers whose keys are known. */
  servers: Set<string>;
  /** For the WebAssembly module. */
  json: string;
}

/**
 * Who may be in a channel's group, and their servers' keys. Servers whose
 * keys can't be had are left out. `refetch`: servers whose keys are fetched
 * now, participants' or not.
 */
async function trustFor(channel: ChannelEntryLike, keysMaxAgeMs = KEYS_TTL_MS, refetch: string[] = []): Promise<Trust> {
  const participants = await participantsOf(channel);
  const servers = [...new Set([...participants.map(serverOfHandle), ...refetch])];
  const known: Record<string, unknown> = {};
  await Promise.all(
    servers.map(async (server) => {
      const keys = await serverKeys(server, refetch.includes(server) ? 0 : keysMaxAgeMs);
      if (keys) known[server] = keys;
    }),
  );
  return {
    participants: new Set(participants),
    servers: new Set(Object.keys(known)),
    json: JSON.stringify({ participants, server_keys: known }),
  };
}

/** The server named by an `unknown_server_key` error. */
function missingServer(err: unknown): string | null {
  if (wasmCode(err) !== "unknown_server_key") return null;
  return /server (\S+)$/.exec(err instanceof Error ? err.message : String(err))?.[1] ?? null;
}

/**
 * Runs an MLS operation that checks certificates. If it misses a server's
 * key (the server rotated it, or belongs to someone who left), that
 * server's keys are fetched and it runs again; the module leaves its state
 * unchanged in that case. Throws `Interrupted` if the server is unreachable.
 */
async function withKeys<T>(channel: ChannelEntryLike, trust: Trust, op: (trust: string) => T): Promise<T> {
  const c = ctx;
  const refetched: string[] = [];
  for (;;) {
    try {
      return op(trust.json);
    } catch (err) {
      const server = missingServer(err);
      if (!server) throw err;
      if (refetched.includes(server)) {
        throw keyCache.get(server)?.failed ? new Interrupted(`no keys of ${server}`) : err;
      }
      refetched.push(server);
      trust = await trustFor(channel, KEYS_TTL_MS, refetched);
      if (ctx !== c) throw new Interrupted("encryption stopped");
    }
  }
}

// ----------------------------------------------------------------- queues

const queues = new Map<Key, Promise<unknown>>();

/** Runs `fn` after all earlier work on the same channel. */
function enqueue<T>(key: Key, fn: () => Promise<T>): Promise<T> {
  const prev = queues.get(key) ?? Promise.resolve();
  const next = prev.catch(() => {}).then(fn);
  queues.set(key, next);
  return next;
}

/** Channels whose state is current: live events are applied directly. */
const live = new Set<Key>();

/** Channels that stopped being live after an error and will be reopened. */
const reopens = new Map<Key, { failures: number; timer: ReturnType<typeof setTimeout> | null }>();
const REOPEN_MS = 5000;
const REOPEN_MAX_MS = 5 * 60_000;

/** Opens a channel again after a pause that doubles with each failure. */
function reopenLater(channel: ChannelEntryLike) {
  const c = ctx;
  const entry = reopens.get(channel.key) ?? { failures: 0, timer: null };
  if (!c || entry.timer) return;
  reopens.set(channel.key, entry);
  entry.timer = setTimeout(
    () => {
      entry.timer = null;
      if (ctx === c) void openEncryptedChannel(findChannelByKey(channel.key) ?? channel);
    },
    Math.min(REOPEN_MAX_MS, REOPEN_MS * 2 ** entry.failures++),
  );
}

/** The channel works again (or encryption stops): no retry needed. */
function clearReopen(key: Key) {
  const timer = reopens.get(key)?.timer;
  if (timer) clearTimeout(timer);
  reopens.delete(key);
}

/** Whether live events of a channel are decrypted as they arrive. */
export function isLive(key: Key): boolean {
  if (!ctx && tabs?.isFollowing) return useE2ee.getState().channels[key]?.status === "ready";
  return live.has(key);
}

/**
 * `remote`: decrypted by the tab running encryption (see `e2eeTabs`), so
 * only that tab shows a desktop notification.
 */
type DecryptListener = (channel: ChannelEntryLike, message: Message, payload: Payload, remote?: boolean) => void;
let decryptListener: DecryptListener | null = null;

/** Called once for every message this device decrypts from the server. */
export function setDecryptListener(fn: DecryptListener | null): void {
  decryptListener = fn;
}

function clientFor(server: string): ApiClient {
  // Imported lazily to avoid a module cycle with the session store.
  const client = sessionClients()[server];
  if (!client) throw new ApiError(0, "not_connected", `not connected to ${server}`);
  return client;
}

let sessionClients: () => Record<string, ApiClient> = () => ({});

/** The session store registers how to find the client of a server. */
export function setClientLookup(fn: () => Record<string, ApiClient>) {
  sessionClients = fn;
}

// ------------------------------------------------------------------ tabs

/** Links this tab with the account's other tabs (see `e2eeTabs`). */
let tabs: TabLink | null = null;
let stopPublishing: (() => void) | null = null;
let lockAbort: AbortController | null = null;

/** A channel as plain data, to pass to the leader tab. */
const plain = (c: ChannelEntryLike): ChannelEntryLike => ({
  key: c.key,
  server: c.server,
  id: c.id,
  kind: c.kind,
  recipients: c.recipients,
});

/** In a follower tab: runs `fn` in the tab that runs encryption. */
function viaLeader<T>(fn: string, ...args: unknown[]): Promise<T> | null {
  return !ctx && tabs?.isFollowing ? tabs.call<T>(fn, args) : null;
}

/** What follower tabs may run in the leader tab. */
const leaderCalls: Record<string, (...args: never[]) => unknown> = {
  openEncryptedChannel,
  sendEncrypted,
  callKey,
  restoreHistory,
  encryptedEditsOf,
  setupBackup,
  enterRecoveryKey,
  currentRecoveryKey,
  disableBackup,
  markVerified,
  clearVerification,
  refreshOwnDevices: () => refreshOwnDevices(),
  acknowledgeDevice,
  removeOwnDevice,
  channelDeviceList,
  signOut: () => stopE2ee(true),
};

function snapshot(): StatePatch {
  const { decrypted, ...fields } = useE2ee.getState();
  return { fields, decrypted: { set: decrypted, del: [] }, full: true };
}

function linkTabs(account: string): TabLink {
  tabs?.close();
  tabs = new TabLink(`rookla.e2ee:${account}`, {
    call: async (fn, args) => {
      const f = leaderCalls[fn];
      if (!f) throw new Error(`unknown call ${fn}`);
      return (f as (...a: unknown[]) => unknown)(...args);
    },
    snapshot,
    state: (patch) => useE2ee.setState((s) => applyPatch(s as unknown as Record<string, unknown>, patch)),
    event: (name, data) => {
      if (name === "decrypted") {
        const d = data as { channel: ChannelEntryLike; message: Message; payload: Payload };
        decryptListener?.(d.channel, d.message, d.payload, true);
      } else if (name === "signedOut") {
        void stopE2ee(false);
      }
    },
  });
  return tabs;
}

/** This tab runs encryption now: share the state with the other tabs. */
function lead(link: TabLink) {
  stopPublishing?.();
  link.lead();
  stopPublishing = useE2ee.subscribe((next, prev) => {
    const patch = diffState(prev as unknown as Record<string, unknown>, next as unknown as Record<string, unknown>);
    if (patch) link.publish(patch);
  });
}

// ------------------------------------------------------------- lifecycle

/** Starts E2EE for the logged-in account (idempotent). */
export function startE2ee(home: ApiClient, account: string): Promise<void> {
  if (ctx?.account === account) return Promise.resolve();
  starting ??= start(home, account).finally(() => {
    starting = null;
  });
  return starting;
}

/** Thrown by `acquireLock` when the browser has no Web Locks. */
class NoWebLocks extends Error {}

/**
 * Holds an exclusive Web Lock for the account until the returned function
 * is called. If another tab holds it, waits (status "locked"). Without the
 * Web Locks API several tabs could act as the same MLS device and diverge,
 * so encryption is refused instead (status "unsupported").
 */
async function acquireLock(account: string, link: TabLink, signal: AbortSignal): Promise<() => void> {
  const locks = typeof navigator !== "undefined" ? navigator.locks : undefined;
  if (!locks) throw new NoWebLocks("Web Locks API unavailable");
  const name = `rookla.e2ee:${account}`;
  let release!: () => void;
  const held = new Promise<void>((r) => (release = r));
  const acquired = await new Promise<boolean>((resolve) => {
    void locks.request(name, { ifAvailable: true }, async (lock) => {
      resolve(lock !== null);
      if (lock) await held;
    });
  });
  if (!acquired) {
    // Another tab runs encryption: follow it until it closes.
    useE2ee.setState({ status: "locked" });
    link.follow();
    await new Promise<void>((resolve, reject) => {
      locks
        .request(name, { signal }, async () => {
          resolve();
          await held;
        })
        .catch(reject);
    });
    useE2ee.setState({ status: "starting" });
  }
  return release;
}

async function start(home: ApiClient, account: string) {
  useE2ee.setState({ status: "starting", error: null });
  scheme = new URL(home.serverUrl).protocol;
  let release: (() => void) | null = null;
  const link = linkTabs(account);
  const abort = new AbortController();
  lockAbort = abort;
  try {
    release = await acquireLock(account, link, abort.signal);
    // Channels a former leader had open (mirrored while following).
    const reopen = Object.keys(useE2ee.getState().channels);
    useE2ee.setState({ status: "starting", channels: {} });
    lead(link);
    const wasm = await loadWasm();
    const store = await SecureStore.open(account);
    const stored = await store.getBytes("device");
    let device: WasmDevice | null = null;
    let devices = await rest.listDevices(home);
    if (stored) {
      try {
        device = wasm.E2eeDevice.importState(stored);
        const me = device.me();
        const id = me ? (JSON.parse(me) as DeviceRef).device_id : null;
        // Removed on another device: start over. A device that was never
        // certified (registration interrupted) finishes registering below.
        if (id && !devices.some((d) => d.id === id)) {
          device.free();
          device = null;
        }
      } catch {
        device = null;
      }
      if (!device) await store.wipe();
    }
    if (!device) {
      device = wasm.E2eeDevice.generate();
      // Saved before the server knows the key, so an interrupted
      // registration resumes with the same key instead of leaving an
      // unusable device in the account.
      await store.putBytes("device", device.exportState());
    }
    if (!device.me()) {
      const key = device.signatureKey();
      let registered = devices.find((d) => deviceKey(d) === key);
      if (!registered) {
        try {
          registered = await rest.registerDevice(home, deviceName(), key);
        } catch (err) {
          // Registered after all (the answer got lost): take it from the list.
          if (!(err instanceof ApiError && err.code === "device_exists")) throw err;
          devices = await rest.listDevices(home);
          registered = devices.find((d) => deviceKey(d) === key);
          if (!registered) throw err;
        }
        devices = [...devices.filter((d) => d.id !== registered!.id), registered];
      }
      const keys = await fetchServerKeys(home.serverName);
      device.setCertificate(
        JSON.stringify(registered.certificate),
        JSON.stringify({ [serverOfHandle(account)]: keys }),
      );
    }
    const me = JSON.parse(device.me()!) as DeviceRef;
    await store.putBytes("device", device.exportState());
    const mine = devices.find((d) => d.id === me.device_id)!;

    const info = await rest.getBackup(home).catch((err) => {
      if (err instanceof ApiError && err.status === 404) return null;
      throw err;
    });
    let recovery = await store.get<string>("recovery");
    if (recovery && !(info && wasm.recoveryKeyCheck(recovery) === info.key_check)) {
      await store.delete("recovery");
      recovery = null;
    }

    const storedTrust = parseTrust(await store.get<unknown>("trust"));
    const trust = storedTrust ?? emptyTrust();
    // Verifications stored by an earlier version, one entry per contact.
    for (const [name, v] of await store.list<{ keys: string[]; at?: string }>("verified:")) {
      trust.verified[name.slice("verified:".length)] = { keys: v.keys, at: v.at ?? new Date().toISOString() };
      await store.delete(name);
    }
    const print = await fingerprint(device.signatureKey());
    ctx = { account, home, wasm, store, device, me, recoveryKey: recovery, release, trust };
    await refreshKeyPackages(mine);
    keyPackageTimer ??= setInterval(() => void refreshKeyPackages().catch(() => {}), KEY_PACKAGE_CHECK_MS);
    useE2ee.setState({
      status: "ready",
      device: { id: me.device_id, name: mine.name, fingerprint: print },
      backup: { info, hasKey: recovery !== null },
      verified: verifiedKeys(trust),
    });
    void initTrust(storedTrust === null, devices);
    const started = ctx;
    void (async () => {
      await dropOldOutgoing(started);
      await resumeBackup(started);
      if (info && ctx === started) await forgetBackedUp();
    })().catch((err) => console.warn("[e2ee] resuming the backup failed", err));
    for (const server of Object.keys(sessionClients())) void processWelcomes(server);
    for (const key of reopen) {
      const channel = findChannelByKey(key);
      if (channel?.encrypted) void openEncryptedChannel(channel);
    }
  } catch (err) {
    release?.();
    ctx = null;
    // Stopped while waiting for another tab: nothing failed.
    if (abort.signal.aborted) return;
    if (err instanceof NoWebLocks) {
      console.warn("[e2ee] this browser has no Web Locks; encryption is disabled");
      useE2ee.setState({ status: "unsupported", error: null });
      return;
    }
    if (err instanceof StorageUnavailable) {
      console.warn("[e2ee] encryption needs storage", err);
      useE2ee.setState({ status: "error", error: "storage_unavailable" });
      return;
    }
    console.error("[e2ee] start failed", err);
    useE2ee.setState({ status: "error", error: err instanceof Error ? err.message : String(err) });
  }
}

let keyPackageTimer: ReturnType<typeof setInterval> | null = null;

/**
 * Keeps enough fresh key packages on the server for others to add this
 * device, replaces the last-resort package weekly and drops the private
 * parts of packages too old to be used.
 */
async function refreshKeyPackages(known?: Device): Promise<void> {
  const c = ctx;
  if (!c) return;
  const mine = known ?? (await rest.listDevices(c.home)).find((d) => d.id === c.me.device_id);
  if (!mine || ctx !== c) return;
  await adoptCertificate(c, mine);
  const now = Math.floor(Date.now() / 1000);
  const fresh =
    mine.key_packages < KEY_PACKAGE_REFILL
      ? (JSON.parse(c.device.keyPackages(KEY_PACKAGE_TARGET - mine.key_packages, false, now)) as string[])
      : [];
  const lastAt = mine.last_resort_at ? Date.parse(mine.last_resort_at) : 0;
  const lastResort =
    Date.now() - lastAt > LAST_RESORT_ROTATE_MS
      ? (JSON.parse(c.device.keyPackages(1, true, now)) as string[])[0]
      : undefined;
  const pruned = c.device.pruneKeyPackages(now, KEY_PACKAGE_KEEP_S);
  if (!fresh.length && !lastResort && !pruned) return;
  // Private parts must be stored before the packages are public.
  await persist();
  if (fresh.length || lastResort) await rest.uploadKeyPackages(c.home, c.me.device_id, fresh, lastResort);
}

/**
 * Installs a certificate the home server re-issued (after rotating its
 * signing key). Groups then update this device's leaf when they are next
 * reconciled; open ones right away.
 */
async function adoptCertificate(c: Context, mine: Device): Promise<void> {
  const current = JSON.parse(c.device.certificate() ?? "null") as Device["certificate"] | null;
  const issued = mine.certificate;
  if (current && current.signature === issued.signature) return;
  const keys = await fetchServerKeys(c.home.serverName);
  if (ctx !== c) return;
  c.device.setCertificate(JSON.stringify(issued), JSON.stringify({ [serverOfHandle(c.account)]: keys }));
  await persist();
  reconciled.clear();
  for (const key of live) {
    const channel = findChannelByKey(key);
    if (channel?.encrypted) {
      void enqueue(key, () => reconcile(channel)).catch((err) => console.warn("[e2ee] credential update failed", err));
    }
  }
}

/** Removes this device (on sign-out) and wipes its local state. */
export async function stopE2ee(removeDevice: boolean): Promise<void> {
  const link = tabs;
  // Stop waiting for the lock first: the leader may release it now.
  lockAbort?.abort();
  lockAbort = null;
  if (removeDevice && !ctx && link?.isFollowing) await link.call("signOut", []).catch(() => {});
  await starting?.catch(() => {});
  if (removeDevice && ctx) link?.emit("signedOut", null);
  stopPublishing?.();
  stopPublishing = null;
  link?.close();
  if (tabs === link) tabs = null;
  const c = ctx;
  ctx = null;
  queues.clear();
  live.clear();
  unsaved.clear();
  for (const key of [...reopens.keys()]) clearReopen(key);
  loadedCaches.clear();
  tombstonesChecked.clear();
  memberCache.clear();
  reconciled.clear();
  membersChecked.clear();
  restored.clear();
  restoreFrom.clear();
  clearRestoreRetries();
  clearBackupQueue();
  keyCache.clear();
  listed.clear();
  if (trustTimer) clearInterval(trustTimer);
  trustTimer = null;
  if (keyPackageTimer) clearInterval(keyPackageTimer);
  keyPackageTimer = null;
  for (const timer of keyRefresh.values()) clearTimeout(timer);
  keyRefresh.clear();
  useE2ee.setState(initial);
  if (!c) return;
  if (removeDevice) {
    // Don't hang while the server is unreachable: the local wipe matters
    // more. The device can still be removed later in the encryption
    // settings of another device.
    await Promise.race([
      rest.deleteDevice(c.home, c.me.device_id).catch(() => {}),
      new Promise((resolve) => setTimeout(resolve, 5000)),
    ]);
    await writing;
    await c.store.wipe().catch(() => {});
  }
  c.device.free();
  c.release();
}

// ---------------------------------------------------------- group setup

interface CommitJson extends rest.CommitBody {
  epoch: number;
}

function isConflict(err: unknown) {
  return err instanceof ApiError && err.status === 409;
}

/** Publishes the group's current epoch (see `E2eeState.epochs`). */
function noteEpoch(channel: ChannelEntryLike, gid: string) {
  const c = ctx;
  if (!c || !c.device.hasGroup(gid)) return;
  const epoch = c.device.epoch(gid);
  if (useE2ee.getState().epochs[channel.key] === epoch) return;
  useE2ee.setState((s) => ({ epochs: { ...s.epochs, [channel.key]: epoch } }));
  noteDevices(channel);
}

/** Whether the server definitely didn't take a request it answered like this. */
const refused = (err: unknown) =>
  err instanceof ApiError && err.status >= 400 && err.status < 500 && err.status !== 408;

/**
 * Submits a pending commit and merges it if accepted. Returns null if
 * another commit won the epoch.
 *
 * Without a clear answer the server may have taken the commit. Dropping it
 * then would leave this device in an epoch everyone else has left, so it
 * stays pending until the log tells (`settlePending`, for a `join`
 * `settleJoin`).
 */
async function submit(channel: ChannelEntryLike, gid: string, out: CommitJson, join = false): Promise<Id | null> {
  const c = ctx!;
  let api: ApiClient;
  try {
    api = clientFor(channel.server);
    if (join) {
      const joining: Joining = { epoch: out.epoch, commit: out.commit };
      await c.store.put(joiningName(channel.key), joining);
    }
    await persist();
  } catch (err) {
    // Never sent.
    c.device.discardPending(gid);
    throw err;
  }
  let id: Id;
  try {
    id = (await rest.submitCommit(api, channel.id, out, c.me.device_id)).message_id;
  } catch (err) {
    if (!refused(err)) {
      live.delete(channel.key);
      reopenLater(channel);
      throw err;
    }
    c.device.discardPending(gid);
    await persist();
    if (join) await c.store.delete(joiningName(channel.key));
    if (isConflict(err)) return null;
    throw err;
  }
  c.device.mergePending(gid);
  await persist();
  noteEpoch(channel, gid);
  return id;
}

/** A commit that creates or joins a group, kept until its outcome is known. */
interface Joining {
  epoch: number;
  commit: string;
}

const joiningName = (key: Key) => `joining:${key}`;

/**
 * Finds out what became of a join whose answer never arrived. Returns the
 * id of the commit if the server took it (the device is in the group then).
 */
async function settleJoin(channel: ChannelEntryLike, gid: string): Promise<Id | null> {
  const c = ctx!;
  const joining = await c.store.get<Joining>(joiningName(channel.key));
  if (!joining) return null;
  if (c.device.hasGroup(gid)) {
    const taken = await rest.commitOfEpoch(clientFor(channel.server), channel.id, joining.epoch).catch((err: unknown) => {
      // Older servers can't tell: join again.
      if (err instanceof ApiError && err.status === 404) return undefined;
      throw err;
    });
    if (taken?.encrypted?.data === joining.commit) {
      if (c.device.hasPendingCommit(gid)) c.device.mergePending(gid);
      await persist();
      noteEpoch(channel, gid);
      return taken.id;
    }
    c.device.deleteGroup(gid);
    await persist();
  }
  await c.store.delete(joiningName(channel.key));
  return null;
}

/** Makes sure this device is in the channel's MLS group. */
async function ensureGroup(channel: ChannelEntryLike): Promise<void> {
  const c = ctx!;
  const gid = groupIdOf(c.wasm, channel);
  if (c.device.hasGroup(gid) && (await getCursor(channel.key))) return noteEpoch(channel, gid);
  const api = clientFor(channel.server);
  const joined = async (id: Id) => {
    // What was checked in an earlier group says nothing about this one.
    membersChecked.delete(channel.key);
    reconciled.delete(channel.key);
    await setCursor(channel.key, id);
    await setJoined(channel.key, id);
    await c.store.delete(joiningName(channel.key));
  };
  const earlier = await settleJoin(channel, gid);
  if (earlier) return joined(earlier);
  // Fresh keys: a welcome that fails to verify is deleted.
  const trust = await trustFor(channel, 0);

  for (let attempt = 0; attempt < 5; attempt++) {
    // Someone may already have added us, also while we tried ourselves.
    if (await joinByWelcome(channel, gid, api, trust, joined)) return;
    const state = await rest.groupState(api, channel.id);
    let out: CommitJson;
    if (state.epoch === null) {
      const claimed = checkable(await rest.claimKeyPackages(api, channel.id, c.me), trust);
      out = JSON.parse(
        await withKeys(channel, trust, (t) => c.device.createGroup(gid, JSON.stringify(claimed), t)),
      ) as CommitJson;
    } else {
      out = JSON.parse(
        await withKeys(channel, trust, (t) => c.device.joinExternal(gid, state.group_info!, t)),
      ) as CommitJson;
    }
    const id = await submit(channel, gid, out, true);
    if (id) return joined(id);
  }
  throw new Error("could not join the encrypted conversation");
}

/** Joins with a welcome addressed to this device, if there is a usable one. */
async function joinByWelcome(
  channel: ChannelEntryLike,
  gid: string,
  api: ApiClient,
  trust: Trust,
  joined: (id: Id) => Promise<void>,
): Promise<boolean> {
  const c = ctx!;
  for (const w of await rest.listWelcomes(api, c.me.device_id, channel.id)) {
    try {
      await withKeys(channel, trust, (t) => c.device.joinWelcome(gid, w.welcome, t));
    } catch (err) {
      if (err instanceof ApiError || retryable(err)) throw err;
      console.warn("[e2ee] unusable welcome", wasmCode(err));
      await rest.deleteWelcome(api, w.id).catch(() => {});
      continue;
    }
    // The position first: a welcome can't be used again once the state is
    // stored, but without the state the position means nothing.
    await joined(w.commit_message_id);
    await persist();
    noteEpoch(channel, gid);
    await rest.deleteWelcome(api, w.id).catch(() => {});
    return true;
  }
  return false;
}

/**
 * Drops devices whose server's keys can't be had, so they don't keep the
 * others out. A later reconcile adds them.
 */
function checkable<T extends DeviceRef>(devices: T[], trust: Trust): T[] {
  return devices.filter((d) => trust.servers.has(serverOfHandle(d.user)));
}

/** The device can't follow the group any more and has to join again. */
class BrokenGroup extends Error {}

/** Forgets where the device was in the group, and joins again soon. */
async function broken(channel: ChannelEntryLike): Promise<BrokenGroup> {
  live.delete(channel.key);
  // In case the caller doesn't do it right away.
  reopenLater(channel);
  await persist();
  await ctx?.store.delete(cursorName(channel.key));
  return new BrokenGroup();
}

/**
 * Processes one message of the channel's log. `batch`: collects decrypted
 * messages instead of showing them (see `setDecrypted`). Throws if the
 * message has to be processed later (nothing was used up then) or, as
 * `BrokenGroup`, if the device has to join again.
 */
async function processOne(channel: ChannelEntryLike, message: Message, trust: Trust, batch?: [Id, Decrypted][]) {
  const c = ctx!;
  const enc = message.encrypted;
  if (!enc) return;
  if (enc.kind === "application" && useE2ee.getState().decrypted[keyOf(channel.server, message.id)]) return;
  const gid = groupIdOf(c.wasm, channel);
  let result: {
    kind: "application" | "commit" | "stale" | "own";
    sender?: DeviceRef;
    plaintext?: string;
    added?: DeviceRef[];
    self_removed?: boolean;
  };
  // A commit's certificates are checked against recently fetched keys.
  if (enc.kind === "commit") trust = await trustFor(channel, COMMIT_KEYS_MAX_AGE_MS);
  try {
    result = JSON.parse(await withKeys(channel, trust, (t) => c.device.process(gid, enc.data, t)));
  } catch (err) {
    const left = !trust.participants.has(message.author.handle);
    // The server of someone who left may never come back: don't wait for it.
    const giveUp = enc.kind === "application" && err instanceof Interrupted && left && ctx === c;
    if (!giveUp && (err instanceof ApiError || retryable(err))) throw err;
    if (enc.kind === "commit") {
      // We can't follow the group any more: rejoin from the latest state.
      console.warn("[e2ee] commit failed, rejoining", wasmCode(err));
      c.device.deleteGroup(gid);
      throw await broken(channel);
    }
    const error = giveUp ? "unknown_server_key" : wasmCode(err);
    setDecrypted(channel.key, channel.server, message.id, { error }, batch);
    return;
  }
  if (result.kind === "commit") {
    // Someone who isn't a participant (any more, or as far as we know) got
    // in: check the membership before sending anything.
    if (result.added?.some((d) => !trust.participants.has(d.user))) invalidateMembers(channel.key);
    noteEpoch(channel, gid);
  }
  if (result.kind === "application") {
    const payload = decodePayload(result.plaintext ?? "");
    const value: Decrypted = payload
      ? { sender: result.sender, payload, ...franked(c.wasm, payload) }
      : { error: "invalid_payload" };
    setDecrypted(channel.key, channel.server, message.id, value, batch);
    if (payload) {
      backupLater(channel, message.id, value);
      try {
        decryptListener?.(channel, message, payload);
      } catch (err) {
        console.warn("[e2ee] decrypt listener failed", err);
      }
      tabs?.emit("decrypted", { channel: plain(channel), message, payload });
    }
  } else if (result.kind === "own") {
    const sent = await findOutgoing(channel, enc.franking_tag);
    if (sent) {
      // The server took it, but the answer never arrived.
      const value: Decrypted = { sender: c.me, payload: sent.payload, ...franked(c.wasm, sent.payload) };
      setDecrypted(channel.key, channel.server, message.id, value, batch);
      backupLater(channel, message.id, value);
      settleOutgoing(sent.name);
    } else {
      // Sent by this device, but the local copy is gone.
      setDecrypted(channel.key, channel.server, message.id, { error: "unavailable" }, batch);
    }
  } else if (result.kind === "commit" && result.self_removed) {
    throw await broken(channel);
  } else if (result.kind === "commit") {
    // Devices may have joined or left: update the verification view.
    refreshKeysSoon(channel);
  }
}

/** Catches up with everything after the channel's cursor. */
async function sync(channel: ChannelEntryLike): Promise<void> {
  const api = clientFor(channel.server);
  const trust = await trustFor(channel);
  let cursor = await getCursor(channel.key);
  let after = rest.messagesAfter;
  while (cursor) {
    const from = cursor;
    const page = await after(api, channel.id, from, PAGE).catch((err: unknown) => {
      if (!(err instanceof ApiError && err.status === 403)) throw err;
      // Without READ_HISTORY: the commits at least, to read what comes next.
      after = rest.commitsAfter;
      return after(api, channel.id, from, PAGE);
    });
    const batch: [Id, Decrypted][] = [];
    try {
      for (const m of page) {
        await processOne(channel, m, trust, batch);
        cursor = m.id;
      }
    } finally {
      showDecrypted(channel.server, batch);
    }
    await persist();
    await setCursor(channel.key, cursor);
    if (page.length < PAGE) break;
  }
  live.add(channel.key);
}

/** When membership was last reconciled successfully. */
const reconciled = new Map<Key, number>();
const RECONCILE_MS = 60_000;
/**
 * Channels whose group holds no one who lost access since the membership
 * was last invalidated (opening, reconnect, permission events). Sending
 * waits for this, so a removed member can't read new messages.
 */
const membersChecked = new Set<Key>();

const same = (a: DeviceRef, b: DeviceRef) => a.user === b.user && a.device_id === b.device_id;

/** Adds participants' new devices and removes deleted ones. */
async function reconcile(channel: ChannelEntryLike): Promise<void> {
  const c = ctx!;
  const started = Date.now();
  if (started - (reconciled.get(channel.key) ?? 0) < RECONCILE_MS) return;
  await settlePending(channel);
  const gid = groupIdOf(c.wasm, channel);
  const api = clientFor(channel.server);
  const { devices, answered } = await rest.channelDeviceQuery(api, channel.id);
  noteDevices(channel, devices);
  const members = JSON.parse(c.device.members(gid)) as DeviceRef[];
  const trust = await trustFor(channel);
  const outsiders = JSON.parse(c.device.outsiders(gid, trust.json)) as DeviceRef[];
  // Users whose device list is complete, even if empty (their last device
  // signed out). Older servers don't say: then only users with devices.
  const users = new Set(answered ?? devices.map((d) => d.user));
  // My own devices are known to my home server, whatever this one says.
  if (!users.has(c.me.user) && members.some((m) => m.user === c.me.user && !same(m, c.me))) {
    const own = await rest.listDevices(c.home).catch(() => null);
    if (own) {
      users.add(c.me.user);
      devices.push(...own.map((d) => ({ user: c.me.user, device_id: d.id, certificate: d.certificate })));
    }
  }
  // Drop devices of users who lost access to the channel, devices that got
  // in without a valid certificate (see `Device::outsiders`), and deleted
  // devices (only of users whose device list we actually got).
  const stale = members.filter(
    (m) =>
      !same(m, c.me) &&
      (outsiders.some((o) => same(o, m)) || (users.has(m.user) && !devices.some((d) => same(d, m)))),
  );
  if (stale.length) {
    const out = JSON.parse(c.device.removeMembers(gid, JSON.stringify(stale))) as CommitJson;
    if (!(await submit(channel, gid, out))) return;
  }
  membersChecked.add(channel.key);
  // The home server re-certified this device: carry the new certificate
  // into the group.
  if (c.device.credentialOutdated(gid)) {
    const out = JSON.parse(c.device.refreshCredential(gid)) as CommitJson;
    if (!(await submit(channel, gid, out))) return;
  }
  const room = isDm(channel) ? Infinity : CHANNEL_DEVICES_MAX - (members.length - stale.length);
  const missing = checkable(devices, trust)
    .filter(
      (d) =>
        trust.participants.has(d.user) &&
        !members.some((m) => same(m, d) && !stale.includes(m)) &&
        !same(d, c.me),
    )
    .slice(0, Math.max(0, room));
  if (!missing.length) return void reconciled.set(channel.key, started);
  const claimed = (
    await rest.claimKeyPackages(api, channel.id, c.me, [...new Set(missing.map((d) => d.user))])
  ).filter((k) => missing.some((d) => same(d, k)));
  if (claimed.length) {
    try {
      const out = JSON.parse(
        await withKeys(channel, trust, (t) => c.device.addMembers(gid, JSON.stringify(claimed), t)),
      ) as CommitJson;
      if (!(await submit(channel, gid, out))) return;
    } catch (err) {
      if (wasmCode(err) !== "nothing") throw err;
    }
  }
  reconciled.set(channel.key, started);
}

/**
 * Makes sure nobody who lost access is still in the group before a message
 * goes out. A commit that lost a race is retried once after catching up.
 */
async function ensureMembership(channel: ChannelEntryLike): Promise<void> {
  for (let attempt = 0; !membersChecked.has(channel.key); attempt++) {
    if (attempt === 2) throw new ApiError(0, "e2ee_membership", "membership could not be updated");
    if (attempt === 1) await prepare(channel);
    reconciled.delete(channel.key);
    await reconcile(channel);
  }
}

/**
 * Resolves a commit whose answer never arrived (the app stopped, or the
 * request failed). If the server took it, `sync` finds it in the log and
 * applies it; if it is still pending and the server's epoch equals ours,
 * it was never accepted and is dropped (reconcile redoes what it was for).
 */
async function settlePending(channel: ChannelEntryLike): Promise<void> {
  const c = ctx!;
  const gid = groupIdOf(c.wasm, channel);
  for (let attempt = 0; c.device.hasPendingCommit(gid); attempt++) {
    if (attempt === 3) throw new Interrupted("commit still pending");
    const state = await rest.groupState(clientFor(channel.server), channel.id);
    if (state.epoch === c.device.epoch(gid)) {
      c.device.discardPending(gid);
      await persist();
      reconciled.delete(channel.key);
      return;
    }
    // The group moved on after the last catch-up.
    await sync(channel);
  }
}

/** Joins, catches up and repairs the group; repeats once if it broke. */
async function prepare(channel: ChannelEntryLike) {
  for (let attempt = 0; ; attempt++) {
    try {
      await ensureGroup(channel);
      await sync(channel);
      await settlePending(channel);
      await catchUpDeletions(channel).catch((err) => console.warn("[e2ee] deletion catch-up failed", err));
      return;
    } catch (err) {
      if (err instanceof BrokenGroup && attempt === 0) continue;
      throw err;
    }
  }
}

// --------------------------------------------------------------- public

/** Prepares an encrypted DM when it is opened. */
export function openEncryptedChannel(channel: ChannelEntryLike): Promise<void> {
  const remote = viaLeader<void>("openEncryptedChannel", plain(channel));
  if (remote) return remote;
  if (!ctx) return Promise.resolve();
  return enqueue(channel.key, async () => {
    if (!ctx) return;
    if (useE2ee.getState().channels[channel.key]?.status !== "ready") setChannel(channel.key, "setup");
    try {
      await loadCache(channel);
      await prepare(channel);
      setChannel(channel.key, "ready");
      const ok = await reconcile(channel).then(
        () => true,
        (err) => console.warn("[e2ee] reconcile failed", err),
      );
      if (ok) clearReopen(channel.key);
    } catch (err) {
      console.error("[e2ee] channel setup failed", err);
      if (retryable(err)) reopenLater(channel);
      setChannel(channel.key, "error", err instanceof ApiError ? err.code : wasmCode(err));
    }
  });
}

/** Channels whose backed-up history was read completely. */
const restored = new Set<Key>();
/** Restores in flight, and where an interrupted one continues (older than). */
const restoring = new Set<Key>();
const restoreFrom = new Map<Key, { before: Id; failedAt: number }>();
/** Retries of failed restores, so an open but idle chat still gets them. */
const restoreRetries = new Map<Key, ReturnType<typeof setTimeout>>();
const RESTORE_RETRY_MS = 30_000;
const BACKUP_PAGE = 500;

function clearRestoreRetries() {
  for (const timer of restoreRetries.values()) clearTimeout(timer);
  restoreRetries.clear();
}

/** Loads backed-up history of a channel (needs the recovery key). */
export function restoreHistory(channel: ChannelEntryLike, messages: Message[]): void {
  const remote = viaLeader<void>("restoreHistory", plain(channel), messages);
  if (remote) return void remote.catch(() => {});
  const c = ctx;
  if (!c?.recoveryKey || restored.has(channel.key) || restoring.has(channel.key)) return;
  const resume = restoreFrom.get(channel.key);
  if (resume && Date.now() - resume.failedAt < RESTORE_RETRY_MS) return;
  const decrypted = useE2ee.getState().decrypted;
  const missing = messages.some(
    (m) => m.encrypted?.kind === "application" && !decrypted[keyOf(channel.server, m.id)]?.payload,
  );
  if (!missing) return;
  restoring.add(channel.key);
  void (async () => {
    // Pages go from newest to oldest; a failed page is retried later from
    // where it stopped, and only a complete pass marks the channel done.
    let before: Id | undefined = resume?.before;
    try {
      for (;;) {
        const entries = await rest.backupEntries(c.home, channel.server, channel.id, before);
        if (ctx !== c || c.recoveryKey === null) return;
        const opened: [Id, Decrypted][] = [];
        for (const e of entries) {
          const key = keyOf(channel.server, e.message_id);
          if (useE2ee.getState().decrypted[key]?.payload) continue;
          try {
            const value = JSON.parse(
              c.wasm.backupOpen(c.recoveryKey, channel.server, channel.id, e.message_id, e.data),
            ) as Decrypted;
            const payload = value.payload ? decodePayload(JSON.stringify(value.payload)) : null;
            if (payload && value.sender) {
              opened.push([e.message_id, { sender: value.sender, payload, ...franked(c.wasm, payload) }]);
            }
          } catch {
            // Entry from another key or tampered with: ignore.
          }
        }
        for (const [id, value] of opened) unsaved.set(msgName(channel.key, id), value);
        showDecrypted(channel.server, opened);
        void saveDecrypted();
        if (entries.length < BACKUP_PAGE) break;
        before = entries[entries.length - 1]!.message_id;
      }
      restoreFrom.delete(channel.key);
      restored.add(channel.key);
      useE2ee.setState((s) => ({ backupSearched: { ...s.backupSearched, [channel.key]: true } }));
    } catch (err) {
      console.warn("[e2ee] backup restore failed", err);
      // An empty cursor starts again from the newest page.
      if (ctx === c) {
        restoreFrom.set(channel.key, { before: before ?? "", failedAt: Date.now() });
        clearTimeout(restoreRetries.get(channel.key));
        restoreRetries.set(
          channel.key,
          setTimeout(() => {
            restoreRetries.delete(channel.key);
            if (ctx === c) restoreHistory(channel, messages);
          }, RESTORE_RETRY_MS),
        );
      }
    } finally {
      restoring.delete(channel.key);
    }
  })();
}

/** The franking tag of a decrypted payload, if it carries a key. */
function franked(wasm: Wasm, payload: Payload): { franking?: string } {
  const tag = payload.fk ? wasm.frankingTag(payload.fk, payload.body) : undefined;
  return tag ? { franking: tag } : {};
}

// ---------------------------------------------------------------- outbox

/**
 * What this device sends, kept until the server's answer is stored: MLS
 * can't decrypt a device's own messages, so without it a message whose
 * answer got lost would be unreadable here. A repeated attempt also has to
 * use the same franking key, as the server keeps the first one's tag.
 */
interface Outgoing {
  payload: Payload;
  at: number;
}

const outboxPrefix = (channelKey: Key) => `outbox:${channelKey}|`;
/** Entries that never turned up are dropped after this long. */
const OUTBOX_KEEP_MS = 30 * 24 * 60 * 60_000;

async function findOutgoing(channel: ChannelEntryLike, tag: string | undefined | null) {
  const c = ctx;
  if (!c || !tag) return null;
  for (const [name, { payload }] of await c.store.list<Outgoing>(outboxPrefix(channel.key))) {
    if (franked(c.wasm, payload).franking === tag) return { name, payload };
  }
  return null;
}

/** Drops an entry once the message itself is stored. */
function settleOutgoing(name: string) {
  const c = ctx;
  if (!c) return;
  const values = [...unsaved];
  void write(async () => {
    await saveMessages(c.store, values);
    await c.store.delete(name);
  }).catch((err) => console.warn("[e2ee] storing messages failed", err));
}

async function dropOldOutgoing(c: Context) {
  for (const [name, { at }] of await c.store.list<Outgoing>("outbox:")) {
    if (Date.now() - at > OUTBOX_KEEP_MS) await c.store.delete(name);
  }
}

const sameContent = (a: Payload, b: Payload) =>
  encodePayload({ ...a, fk: undefined }) === encodePayload({ ...b, fk: undefined });

function randomB64url(bytes: number): string {
  const raw = crypto.getRandomValues(new Uint8Array(bytes));
  return btoa(String.fromCharCode(...raw)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

/** Key material of an end-to-end encrypted call: MLS epoch and secret (base64url). */
export interface CallKey {
  epoch: number;
  secret: string;
}

/**
 * The call key of an encrypted channel for its current MLS epoch. Every
 * member derives the same key in the same epoch; it changes with the
 * epoch (`E2eeState.epochs`), e.g. when a device joins or leaves.
 */
export function callKey(channel: ChannelEntryLike): Promise<CallKey> {
  const remote = viaLeader<CallKey>("callKey", plain(channel));
  if (remote) return remote;
  return enqueue(channel.key, async () => {
    const c = ctx;
    if (!c) throw new ApiError(0, "e2ee_unavailable", "encryption is not ready");
    if (!live.has(channel.key)) await prepare(channel);
    await ensureMembership(channel);
    const gid = groupIdOf(c.wasm, channel);
    noteEpoch(channel, gid);
    return JSON.parse(c.device.callSecret(gid)) as CallKey;
  });
}

/**
 * Encrypts and sends a text message or an edit. `nonce`: the same for a
 * repeated attempt, so the server doesn't store the message twice.
 */
export function sendEncrypted(
  channel: ChannelEntryLike,
  payload: Payload,
  attachments: Id[] = [],
  nonce: string = crypto.randomUUID(),
): Promise<Message> {
  const remote = viaLeader<Message>("sendEncrypted", plain(channel), payload, attachments, nonce);
  if (remote) return remote;
  return enqueue(channel.key, async () => {
    const c = ctx;
    if (!c) throw new ApiError(0, "e2ee_unavailable", "encryption is not ready");
    if (!live.has(channel.key)) await prepare(channel);
    await ensureMembership(channel);
    const gid = groupIdOf(c.wasm, channel);
    const api = clientFor(channel.server);
    const fitting = fitPayload(payload);
    if (!fitting) throw new ApiError(0, "invalid_content", "the message is too long");
    // A fresh franking key per message (see `e2ee/payload.ts`), the same for
    // a repeated attempt.
    const entry = outboxPrefix(channel.key) + nonce;
    const kept = (await c.store.get<Outgoing>(entry))?.payload;
    const sealed: Payload = kept && sameContent(kept, fitting) ? kept : { ...fitting, fk: randomB64url(32) };
    const { franking } = franked(c.wasm, sealed);
    const outgoing: Outgoing = { payload: sealed, at: Date.now() };
    await write(() => c.store.put(entry, outgoing));
    for (let attempt = 0; ; attempt++) {
      const out = JSON.parse(c.device.encrypt(gid, encodePayload(sealed))) as { data: string };
      // The ratchet moved: persist before the ciphertext leaves.
      await persist();
      try {
        const message = await rest.sendEncrypted(
          api,
          channel.id,
          out.data,
          c.me.device_id,
          nonce,
          payload.type === "edit",
          attachments,
          franking,
        );
        // A repeated attempt may be here already, from the channel's log.
        if (!useE2ee.getState().decrypted[keyOf(channel.server, message.id)]?.payload) {
          const value: Decrypted = { sender: { user: c.account, device_id: c.me.device_id }, payload: sealed, franking };
          setDecrypted(channel.key, channel.server, message.id, value);
          backupLater(channel, message.id, value);
        }
        await saveDecrypted();
        settleOutgoing(entry);
        return message;
      } catch (err) {
        if (attempt === 0 && isConflict(err)) {
          await prepare(channel);
          await ensureMembership(channel);
          continue;
        }
        // An earlier attempt may have arrived: then its entry stays.
        if (!kept && attempt === 0 && refused(err)) await c.store.delete(entry).catch(() => {});
        throw err;
      }
    }
  });
}

/** Applies gateway events that concern encryption. */
export function handleE2eeEvent(server: string, event: ServerEvent): void {
  if (event.t === "READY") {
    for (const key of [...live]) if (key.startsWith(`${server}|`)) live.delete(key);
    for (const key of [...tombstonesChecked]) if (key.startsWith(`${server}|`)) tombstonesChecked.delete(key);
    // Back online, maybe: ask unreachable servers again.
    for (const [name, entry] of [...keyCache]) if (entry.failed) keyCache.delete(name);
    if (!ctx) return;
    void processWelcomes(server);
    // Catch up with whatever happened while disconnected. The home server
    // may have restarted after a key rotation: pick up a re-issued
    // certificate first, so reconciling carries it into the groups.
    const home = server === ctx.home.serverName;
    void (home ? refreshKeyPackages().catch(() => {}) : Promise.resolve()).then(() => {
      for (const key of loadedCaches) {
        const channel = findChannelByKey(key);
        if (channel?.server === server && channel.encrypted) {
          invalidateMembers(key);
          void openEncryptedChannel(channel);
        }
      }
    });
    return;
  }
  if (!ctx) return;
  if (event.t === "DEVICES_UPDATE") {
    if (server === ctx.home.serverName) void refreshOwnDevices();
    return;
  }
  if (event.t === "MLS_WELCOME") {
    if (event.d.device_id === ctx.me.device_id) void processWelcomes(server);
    return;
  }
  // Permissions changed: who may read encrypted guild channels may have
  // changed too. Re-check membership (with jitter, so not every member's
  // client commits at the same moment).
  const guildId =
    event.t === "MEMBER_REMOVE" || event.t === "MEMBER_UPDATE" || event.t === "MEMBER_ADD"
      ? event.d.guild_id
      : event.t === "ROLE_UPDATE" || event.t === "ROLE_DELETE" || event.t === "CATEGORIES_UPDATE"
        ? event.d.guild_id
        : event.t === "CHANNEL_UPDATE" && event.d.guild_id
          ? event.d.guild_id
          : null;
  if (guildId) {
    const guild = useChat.getState().guilds[keyOf(server, guildId)];
    for (const channel of guild?.channels ?? []) {
      if (!channel.encrypted || !live.has(channel.key)) continue;
      invalidateMembers(channel.key);
      setTimeout(() => {
        void enqueue(channel.key, () => reconcile(channel)).catch((err) =>
          console.warn("[e2ee] reconcile failed", err),
        );
      }, Math.random() * 3000);
    }
    return;
  }
  if (event.t === "CHANNEL_DELETE" && !event.d.guild_id) {
    // A closed DM misses commits until it comes back: catch up then.
    live.delete(keyOf(server, event.d.id));
    return;
  }
  if (event.t === "MESSAGE_DELETE") {
    const channel = findChannel(server, event.d.channel_id);
    if (!channel?.encrypted) return;
    const id = event.d.id;
    void enqueue(channel.key, () => purge(channel, [id])).catch((err) => console.warn("[e2ee] purge failed", err));
    return;
  }
  if (event.t === "MESSAGE_CREATE" && event.d.encrypted) {
    const message = event.d;
    const channel = findChannel(server, message.channel_id);
    if (!channel?.encrypted) return;
    void enqueue(channel.key, async () => {
      if (!ctx || !live.has(channel.key)) return;
      try {
        const gid = groupIdOf(ctx.wasm, channel);
        // Commits in between never arrived here: get them from the log.
        if (message.encrypted!.epoch > ctx.device.epoch(gid)) {
          await prepare(channel);
          const at = await getCursor(channel.key);
          if (at && !later(message.id, at)) return;
        }
        await processOne(channel, message, await trustFor(channel));
        await persist();
        const cursor = await getCursor(channel.key);
        if (!cursor || later(message.id, cursor)) await setCursor(channel.key, message.id);
      } catch (err) {
        // Later messages are ignored until the channel caught up again.
        live.delete(channel.key);
        if (err instanceof BrokenGroup) void openEncryptedChannel(channel);
        else {
          console.warn("[e2ee] processing failed, catching up later", err);
          reopenLater(channel);
        }
      }
    });
  }
}

/** Joins groups from welcomes addressed to this device. */
async function processWelcomes(server: string): Promise<void> {
  const c = ctx;
  if (!c) return;
  let api: ApiClient;
  try {
    api = clientFor(server);
  } catch {
    return;
  }
  const welcomes = await rest.listWelcomes(api, c.me.device_id).catch(() => []);
  for (const id of new Set(welcomes.map((w) => w.channel_id))) {
    const channel = findChannel(server, id);
    if (!channel?.encrypted) continue;
    // ensureGroup consumes the welcome in order with other channel work.
    void openEncryptedChannel(channel);
  }
}

// ----------------------------------------------------------------- backup

const pendingBackup: { channel: ChannelEntryLike; id: Id; value: Decrypted }[] = [];
let backupTimer: ReturnType<typeof setTimeout> | null = null;
/** Consecutive failed uploads; the retry delay doubles with each. */
let backupFailures = 0;
const BACKUP_RETRY_MAX_MS = 5 * 60_000;
/** Mirrors the server's limits (rookla-proto `e2ee::limits`). */
const BACKUP_ENTRIES_PER_UPLOAD = 100;
const BACKUP_ENTRY_BYTES_MAX = 24 * 1024;
/** Sealed bytes per upload; halved when a server answers 413. */
const BACKUP_BATCH_BYTES = 1024 * 1024;
let backupBatchBytes = BACKUP_BATCH_BYTES;

/** Marks a stored message (by entry name) that isn't in the backup yet. */
const backupMark = (name: string) => `unbacked:${name}`;
/** Set while the messages from before the backup are uploaded. */
const BACKFILLING = "backfilling";
/** Marks a deleted message whose backup copy has to go. */
const forgetMark = (name: string) => `forget:${name}`;

/** Uploads under way (or being put together), and what was deleted meanwhile. */
const backupWork = new Set<Promise<unknown>>();
const purged = new Set<string>();

function trackBackup<T>(work: Promise<T>): Promise<T> {
  const entry: Promise<unknown> = work
    .catch(() => {})
    .then(() => {
      backupWork.delete(entry);
      if (!backupWork.size) purged.clear();
    });
  backupWork.add(entry);
  return work;
}

function backupLater(channel: ChannelEntryLike, id: Id, value: Decrypted) {
  const c = ctx;
  if (!c?.recoveryKey) return;
  pendingBackup.push({ channel, id, value });
  // Written before the message itself, so none is forgotten.
  void write(() => c.store.put(backupMark(msgName(channel.key, id)), 1)).catch(() => {});
  scheduleBackup(2000);
}

/** Drops the marks of messages that are in the backup or never will be. */
function backedUp(c: Context, items: { channel: ChannelEntryLike; id: Id }[]) {
  void write(async () => {
    for (const { channel, id } of items) await c.store.delete(backupMark(msgName(channel.key, id)));
  }).catch(() => {});
}

/** Splits `msg:<server>|<channel>|<message>`. */
function parseMsgName(name: string): { channel: ChannelEntryLike; id: Id } {
  const key = name.slice(4, name.lastIndexOf("|"));
  const at = key.lastIndexOf("|");
  return {
    channel: { key, server: key.slice(0, at), id: key.slice(at + 1) },
    id: name.slice(name.lastIndexOf("|") + 1),
  };
}

/** Queues what an earlier run decrypted but didn't get into the backup. */
async function resumeBackup(c: Context) {
  if (!c.recoveryKey) return;
  if (await c.store.get(BACKFILLING)) return backfill();
  await trackBackup(
    (async () => {
      for (const [mark] of await c.store.list<unknown>("unbacked:")) {
        const name = mark.slice("unbacked:".length);
        const value = await c.store.get<Decrypted>(name);
        if (ctx !== c) return;
        const item = parseMsgName(name);
        if (value?.payload && value.sender && !purged.has(name)) pendingBackup.push({ ...item, value });
        else backedUp(c, [item]);
      }
    })(),
  );
  if (pendingBackup.length) scheduleBackup(2000);
}

let forgetTimer: ReturnType<typeof setTimeout> | null = null;
const FORGET_RETRY_MS = 60_000;

/** Deletes the backup's copies of deleted messages; repeated until it works. */
async function forgetBackedUp(): Promise<void> {
  const c = ctx;
  if (!c) return;
  // An upload under way could bring them back.
  await Promise.all(backupWork);
  const channels = new Map<Key, { channel: ChannelEntryLike; ids: Id[] }>();
  for (const [mark] of await c.store.list<unknown>("forget:")) {
    const { channel, id } = parseMsgName(mark.slice("forget:".length));
    const entry = channels.get(channel.key) ?? { channel, ids: [] };
    entry.ids.push(id);
    channels.set(channel.key, entry);
  }
  try {
    for (const { channel, ids } of channels.values()) {
      for (let i = 0; i < ids.length; i += 100) {
        const batch = ids.slice(i, i + 100);
        if (ctx !== c) return;
        await rest.deleteBackupEntries(c.home, channel.server, channel.id, batch);
        for (const id of batch) await c.store.delete(forgetMark(msgName(channel.key, id)));
      }
    }
  } catch (err) {
    console.warn("[e2ee] backup delete failed, retrying", err);
    if (ctx !== c) return;
    forgetTimer ??= setTimeout(() => {
      forgetTimer = null;
      if (ctx === c) void forgetBackedUp().catch((e) => console.warn("[e2ee] backup delete failed", e));
    }, FORGET_RETRY_MS);
  }
}

function scheduleBackup(ms: number) {
  backupTimer ??= setTimeout(() => void flushBackup(), ms);
}

function clearBackupQueue() {
  pendingBackup.length = 0;
  if (backupTimer) clearTimeout(backupTimer);
  backupTimer = null;
  if (forgetTimer) clearTimeout(forgetTimer);
  forgetTimer = null;
  backupFailures = 0;
  backupBatchBytes = BACKUP_BATCH_BYTES;
}

/** Puts a failed batch back, without what was deleted meanwhile. */
function requeue(batch: typeof pendingBackup) {
  pendingBackup.unshift(...batch.filter((p) => !purged.has(msgName(p.channel.key, p.id))));
}

/**
 * Uploads the next batch. A failed batch goes back to the front of the
 * queue and is retried with backoff, so a transient error doesn't leave a
 * hole in the backup. Only a refusal that a retry can't fix drops it (a
 * replaced backup is backfilled from the local store once unlocked again).
 */
function flushBackup(): Promise<boolean> {
  backupTimer = null;
  return trackBackup(uploadBatch());
}

async function uploadBatch(): Promise<boolean> {
  const c = ctx;
  const info = useE2ee.getState().backup.info;
  if (!c?.recoveryKey || !info || !pendingBackup.length) return true;
  // Sealed entries are taken until the batch is full by count or by size,
  // so the request stays within the server's body limit.
  const batch: typeof pendingBackup = [];
  const entries: BackupEntry[] = [];
  let bytes = 0;
  while (pendingBackup.length && entries.length < BACKUP_ENTRIES_PER_UPLOAD) {
    const { channel, id, value } = pendingBackup[0]!;
    let data: string;
    try {
      data = c.device.backupSeal(c.recoveryKey, channel.server, channel.id, id, JSON.stringify(value));
    } catch (err) {
      console.warn("[e2ee] backup seal failed", err);
      backedUp(c, [pendingBackup.shift()!]);
      continue;
    }
    if (data.length > BACKUP_ENTRY_BYTES_MAX) {
      // The server refuses it, and with it the rest of the batch.
      console.warn("[e2ee] message too large for the backup", id);
      backedUp(c, [pendingBackup.shift()!]);
      continue;
    }
    if (entries.length && bytes + data.length > backupBatchBytes) break;
    batch.push(pendingBackup.shift()!);
    entries.push({ server: channel.server, channel_id: channel.id, message_id: id, data });
    bytes += data.length;
  }
  try {
    if (entries.length) {
      await rest.uploadBackup(c.home, info.version, entries);
      backedUp(c, batch);
      if (ctx === c) setBackupFull(false);
    }
  } catch (err) {
    if (ctx !== c) return false;
    if (err instanceof ApiError && err.status === 413 && batch.length > 1) {
      // An older server with a smaller body limit: send smaller batches.
      requeue(batch);
      backupBatchBytes = Math.max(1, Math.floor(bytes / 2));
      console.warn("[e2ee] backup batch too large, splitting it");
      scheduleBackup(0);
      return false;
    }
    const permanent =
      err instanceof ApiError && err.status >= 400 && err.status < 500 && err.status !== 408 && err.status !== 429;
    if (permanent) {
      console.warn("[e2ee] backup upload refused", err);
      if (err.code === "backup_full") {
        // The rest won't fit either; the settings tell the user.
        pendingBackup.length = 0;
        setBackupFull(true);
      }
    } else {
      requeue(batch);
      backupFailures++;
      console.warn("[e2ee] backup upload failed, retrying", err);
      scheduleBackup(Math.min(BACKUP_RETRY_MAX_MS, 1000 * 2 ** backupFailures));
      return false;
    }
  }
  backupFailures = 0;
  if (pendingBackup.length) scheduleBackup(500);
  else void write(() => c.store.delete(BACKFILLING)).catch(() => {});
  return true;
}

function setBackupFull(full: boolean) {
  if (!!useE2ee.getState().backup.full === full) return;
  useE2ee.setState((s) => ({ backup: { ...s.backup, full } }));
}

/** Uploads every locally known decrypted message to the backup. */
async function backfill() {
  const c = ctx;
  if (!c?.recoveryKey) return;
  await write(() => c.store.put(BACKFILLING, 1)).catch(() => {});
  await trackBackup(
    (async () => {
      for (const [name, value] of await c.store.list<Decrypted>("msg:")) {
        if (!value.payload || !value.sender || purged.has(name)) continue;
        pendingBackup.push({ ...parseMsgName(name), value });
      }
    })(),
  );
  // Uploads batch by batch; after a failure the retry timer takes over.
  if (backupTimer) clearTimeout(backupTimer);
  backupTimer = null;
  while (pendingBackup.length && ctx === c && !backupTimer) {
    if (!(await flushBackup())) break;
  }
}

/**
 * Creates a new backup and returns its recovery key (shown once). `replace`:
 * the user agreed to delete the backup shown in the settings.
 */
export async function setupBackup(replace = false): Promise<string> {
  const remote = viaLeader<string>("setupBackup", replace);
  if (remote) return remote;
  const c = ctx;
  if (!c) throw new ApiError(0, "e2ee_unavailable", "encryption is not ready");
  const recovery = c.device.generateRecoveryKey();
  const replaces = replace ? useE2ee.getState().backup.info?.version : undefined;
  let info: BackupInfo;
  try {
    info = await rest.createBackup(c.home, c.wasm.recoveryKeyCheck(recovery), replaces);
  } catch (err) {
    if (err instanceof ApiError && err.code === "backup_exists") {
      // Another device made one meanwhile: show it, to unlock or replace.
      const other = await rest.getBackup(c.home).catch(() => null);
      if (other && ctx === c) {
        await c.store.delete("recovery");
        c.recoveryKey = null;
        clearBackupQueue();
        useE2ee.setState({ backup: { info: other, hasKey: false }, backupSearched: {} });
      }
    }
    throw err;
  }
  await c.store.put("recovery", recovery);
  c.recoveryKey = recovery;
  useE2ee.setState({ backup: { info, hasKey: true }, backupSearched: {} });
  void backfill();
  void syncTrust();
  return recovery;
}

/** Unlocks the existing backup on this device. Returns false if wrong. */
export async function enterRecoveryKey(input: string): Promise<boolean> {
  const remote = viaLeader<boolean>("enterRecoveryKey", input);
  if (remote) return remote;
  const c = ctx;
  const info = useE2ee.getState().backup.info;
  if (!c || !info) return false;
  let recovery: string;
  try {
    recovery = c.wasm.normalizeRecoveryKey(input);
  } catch {
    return false;
  }
  if (c.wasm.recoveryKeyCheck(recovery) !== info.key_check) return false;
  await c.store.put("recovery", recovery);
  c.recoveryKey = recovery;
  restored.clear();
  restoreFrom.clear();
  clearRestoreRetries();
  useE2ee.setState({ backup: { info, hasKey: true }, backupSearched: {} });
  void backfill();
  void syncTrust();
  return true;
}

export async function currentRecoveryKey(): Promise<string | null> {
  const remote = viaLeader<string | null>("currentRecoveryKey");
  if (remote) return remote;
  return ctx?.recoveryKey ?? null;
}

export async function disableBackup(): Promise<void> {
  const remote = viaLeader<void>("disableBackup");
  if (remote) return remote;
  const c = ctx;
  if (!c) return;
  await rest.deleteBackup(c.home);
  await c.store.delete("recovery");
  c.recoveryKey = null;
  useE2ee.setState({ backup: { info: null, hasKey: false }, backupSearched: {} });
}

// ---------------------------------------------------------- verification

const signatureKeyOf = (d: PublicDevice) =>
  (JSON.parse(d.certificate.payload) as { signature_key: string }).signature_key;

interface DeviceKey extends DeviceRef {
  signature_key: string;
}

/** The devices of each channel's users as last listed by its server. */
const listed = new Map<Key, DeviceKey[]>();

/**
 * Remembers the current device keys of a channel's users: those the server
 * lists (`devices`, if there is a new list) and those in the group. The
 * list alone could leave out a device that reads along.
 */
function noteDevices(channel: ChannelEntryLike, devices?: PublicDevice[]): DeviceKey[] {
  if (devices) {
    listed.set(
      channel.key,
      devices.map((d) => ({ user: d.user, device_id: d.device_id, signature_key: signatureKeyOf(d) })),
    );
  }
  const all = [...(listed.get(channel.key) ?? [])];
  const c = ctx;
  if (c) {
    const gid = groupIdOf(c.wasm, channel);
    const members = c.device.hasGroup(gid) ? (JSON.parse(c.device.memberKeys(gid)) as DeviceKey[]) : [];
    for (const m of members) {
      if (!all.some((d) => d.user === m.user && d.signature_key === m.signature_key)) all.push(m);
    }
  }
  const byUser: Record<string, string[]> = {};
  for (const d of all) (byUser[d.user] ??= []).push(d.signature_key);
  // The same object while nothing changed: the verification dialog starts
  // over with a new one.
  if (JSON.stringify(useE2ee.getState().channelKeys[channel.key]) !== JSON.stringify(byUser)) {
    useE2ee.setState((s) => ({ channelKeys: { ...s.channelKeys, [channel.key]: byUser } }));
  }
  return all;
}

/** Marks a contact's current device keys as verified (stored encrypted). */
export async function markVerified(handle: string, keys: string[]): Promise<void> {
  const remote = viaLeader<void>("markVerified", handle, keys);
  if (remote) return remote;
  const c = ctx;
  if (!c) throw new Error("encryption is not running");
  c.trust = { ...c.trust, verified: { ...c.trust.verified, [handle]: { keys, at: new Date().toISOString() } } };
  await saveTrust(c);
}

export async function clearVerification(handle: string): Promise<void> {
  const remote = viaLeader<void>("clearVerification", handle);
  if (remote) return remote;
  const c = ctx;
  if (!c) throw new Error("encryption is not running");
  c.trust = { ...c.trust, verified: { ...c.trust.verified, [handle]: { keys: null, at: new Date().toISOString() } } };
  await saveTrust(c);
}

const deviceKey = (d: Pick<Device, "certificate">) =>
  (JSON.parse(d.certificate.payload) as { signature_key: string }).signature_key;

/** Stores the trust document, updates the UI and syncs the backup. */
async function saveTrust(c: Context): Promise<void> {
  await c.store.put("trust", c.trust);
  useE2ee.setState({ verified: verifiedKeys(c.trust) });
  void syncTrust();
}

let trustSync: Promise<void> = Promise.resolve();
let trustTimer: ReturnType<typeof setInterval> | null = null;
const TRUST_SYNC_MS = 5 * 60_000;

/**
 * Merges the trust document with the copy in the key backup and uploads
 * the result if it differs. Runs one at a time.
 */
function syncTrust(): Promise<void> {
  trustSync = trustSync.then(async () => {
    const c = ctx;
    const info = useE2ee.getState().backup.info;
    if (!c?.recoveryKey || !info) return;
    const server = c.home.serverName;
    const { channelId, messageId } = TRUST_SLOT;
    const entry = (await rest.backupEntries(c.home, server, channelId)).find((e) => e.message_id === messageId);
    let remote: TrustDoc | null = null;
    if (entry) {
      try {
        remote = parseTrust(JSON.parse(c.wasm.backupOpen(c.recoveryKey, server, channelId, messageId, entry.data)));
      } catch {
        // Unreadable (e.g. sealed with another key): overwrite it.
      }
    }
    const merged = remote ? mergeTrust(c.trust, remote) : c.trust;
    if (ctx !== c) return;
    if (!sameTrust(merged, c.trust)) {
      c.trust = merged;
      await c.store.put("trust", merged);
      useE2ee.setState({ verified: verifiedKeys(merged) });
      void refreshOwnDevices();
    }
    if (!remote || !sameTrust(merged, remote)) {
      const data = c.device.backupSeal(c.recoveryKey, server, channelId, messageId, JSON.stringify(merged));
      await rest.uploadBackup(c.home, info.version, [{ server, channel_id: channelId, message_id: messageId, data }]);
    }
  });
  trustSync = trustSync.catch((err) => console.warn("[e2ee] trust sync failed", err));
  return trustSync;
}

/**
 * After start: pulls the backup copy, then trusts the account's current
 * devices on first use (when nothing is known yet) and looks for unknown
 * ones.
 */
async function initTrust(fresh: boolean, devices: Device[]): Promise<void> {
  const c = ctx;
  if (!c) return;
  await syncTrust();
  if (ctx !== c) return;
  const known = new Set(c.trust.ownDevices);
  const mine = deviceKey(devices.find((d) => d.id === c.me.device_id)!);
  const firstUse = fresh && known.size === 0;
  const add = devices.map(deviceKey).filter((k) => (firstUse || k === mine) && !known.has(k));
  if (add.length) {
    c.trust = { ...c.trust, ownDevices: [...known, ...add].sort() };
    await saveTrust(c);
  } else if (fresh) {
    await c.store.put("trust", c.trust);
  }
  await refreshOwnDevices(devices);
  trustTimer ??= setInterval(() => void syncTrust(), TRUST_SYNC_MS);
}

/** Looks for devices of my account that I haven't acknowledged. */
export async function refreshOwnDevices(list?: Device[]): Promise<void> {
  const remote = viaLeader<void>("refreshOwnDevices");
  if (remote) return remote;
  const c = ctx;
  if (!c) return;
  const devices = list ?? (await rest.listDevices(c.home));
  if (ctx !== c) return;
  const known = new Set(c.trust.ownDevices);
  useE2ee.setState({
    ownUnknown: devices.filter((d) => d.id !== c.me.device_id && !known.has(deviceKey(d))),
  });
}

/** "That was me": trusts a new device of my account. */
export async function acknowledgeDevice(device: Device): Promise<void> {
  const remote = viaLeader<void>("acknowledgeDevice", device);
  if (remote) return remote;
  const c = ctx;
  if (!c) return;
  c.trust = { ...c.trust, ownDevices: [...new Set([...c.trust.ownDevices, deviceKey(device)])].sort() };
  await saveTrust(c);
  await refreshOwnDevices();
}

/** Removes a device from my account. */
export async function removeOwnDevice(device: Device): Promise<void> {
  const remote = viaLeader<void>("removeOwnDevice", device);
  if (remote) return remote;
  const c = ctx;
  if (!c) return;
  await rest.deleteDevice(c.home, device.id);
  await refreshOwnDevices();
}

/** Whether a device of my account is one I acknowledged. */
export function useIsKnownDevice(device: Device): boolean {
  const unknown = useE2ee((s) => s.ownUnknown);
  return !unknown.some((d) => d.id === device.id);
}

const keyRefresh = new Map<Key, ReturnType<typeof setTimeout>>();

/** Reloads a channel's device keys shortly (after commits settle). */
function refreshKeysSoon(channel: ChannelEntryLike) {
  if (keyRefresh.has(channel.key)) return;
  keyRefresh.set(
    channel.key,
    setTimeout(() => {
      keyRefresh.delete(channel.key);
      if (!ctx) return;
      rest
        .channelDevices(clientFor(channel.server), channel.id)
        .then((devices) => void noteDevices(channel, devices))
        .catch(() => {});
    }, 2000),
  );
}

/** Contacts in a channel whose verified devices changed. */
export function useChangedContacts(channelKey: Key | undefined, me: string | undefined): string[] {
  const keys = useE2ee((s) => (channelKey ? s.channelKeys[channelKey] : undefined));
  const verified = useE2ee((s) => s.verified);
  if (!keys) return [];
  return Object.entries(keys)
    .filter(([handle, current]) => handle !== me && verificationStatus(verified[handle], current) === "changed")
    .map(([handle]) => handle);
}

interface ListedDevice {
  user: string;
  device_id: Id;
  signatureKey: string;
  fingerprint: string;
}

/** Devices in a channel's group with their fingerprints. */
export async function channelDeviceList(channel: ChannelEntryLike): Promise<ListedDevice[]> {
  const remote = viaLeader<ListedDevice[]>("channelDeviceList", plain(channel));
  if (remote) return remote;
  const devices = noteDevices(channel, await rest.channelDevices(clientFor(channel.server), channel.id));
  return Promise.all(
    devices.map(async ({ user, device_id, signature_key }) => ({
      user,
      device_id,
      signatureKey: signature_key,
      fingerprint: await fingerprint(signature_key),
    })),
  );
}
