/**
 * Shares one E2EE device between the tabs of a browser profile.
 *
 * Only one tab (the leader, holding the account's Web Lock) runs the MLS
 * device; the others follow: they mirror the leader's state and run
 * encryption calls in the leader tab over a BroadcastChannel. When the
 * leader closes, a waiting follower takes the lock and becomes leader.
 */

import { ApiError } from "../api/client";

/** A state update from the leader: changed top-level fields and decrypted deltas. */
export interface StatePatch {
  fields: Record<string, unknown>;
  decrypted?: { set: Record<string, unknown>; del: string[] };
  /** A complete snapshot (replaces the follower's state). */
  full?: boolean;
}

type Wire =
  | { t: "hello" }
  | { t: "state"; lid: string; patch: StatePatch }
  | { t: "event"; lid: string; name: string; data: unknown }
  | { t: "call"; id: string; to: string; fn: string; args: unknown[] }
  | { t: "reply"; id: string; ok: true; value: unknown }
  | { t: "reply"; id: string; ok: false; error: { status?: number; code?: string; message: string } };

export interface TabHandlers {
  /** Leader: runs a call from a follower. */
  call(fn: string, args: unknown[]): Promise<unknown>;
  /** Leader: the complete state for a new follower. */
  snapshot(): StatePatch;
  /** Follower: applies the leader's state. */
  state(patch: StatePatch): void;
  /** Follower: an event the leader forwards (e.g. a fresh message). */
  event(name: string, data: unknown): void;
}

/** How long a follower waits for the leader to answer a call. */
export const CALL_TIMEOUT_MS = 30_000;

interface Pending {
  resolve: (v: unknown) => void;
  reject: (e: unknown) => void;
  timer: ReturnType<typeof setTimeout>;
  lid: string;
}

export class TabLink {
  private readonly channel: BroadcastChannel;
  private role: "none" | "leader" | "follower" = "none";
  /** My id as leader. */
  private readonly id = crypto.randomUUID();
  /** The leader I follow (learned from its messages). */
  private leader: string | null = null;
  private readonly pending = new Map<string, Pending>();

  constructor(
    name: string,
    private readonly handlers: TabHandlers,
  ) {
    this.channel = new BroadcastChannel(name);
    this.channel.onmessage = (e: MessageEvent<Wire>) => this.receive(e.data);
  }

  get isLeader(): boolean {
    return this.role === "leader";
  }

  /** Whether a leader is known to forward calls to. */
  get isFollowing(): boolean {
    return this.role === "follower" && this.leader !== null;
  }

  /** This tab runs the device now: announces itself with a full snapshot. */
  lead(): void {
    this.role = "leader";
    this.leader = null;
    this.failPending("e2ee_tab_changed");
    this.post({ t: "state", lid: this.id, patch: this.handlers.snapshot() });
  }

  /** Another tab runs the device: asks it for its state. */
  follow(): void {
    this.role = "follower";
    this.post({ t: "hello" });
  }

  /** Leader: sends a state change to the followers. */
  publish(patch: StatePatch): void {
    if (this.role === "leader") this.post({ t: "state", lid: this.id, patch });
  }

  /** Leader: forwards an event to the followers. */
  emit(name: string, data: unknown): void {
    if (this.role === "leader") this.post({ t: "event", lid: this.id, name, data });
  }

  /** Follower: runs `fn` in the leader tab. */
  call<T>(fn: string, args: unknown[]): Promise<T> {
    const lid = this.leader;
    if (this.role !== "follower" || !lid) {
      return Promise.reject(new ApiError(0, "e2ee_unavailable", "encryption is not ready"));
    }
    const id = crypto.randomUUID();
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new ApiError(0, "e2ee_unavailable", "the tab running encryption did not answer"));
      }, CALL_TIMEOUT_MS);
      this.pending.set(id, { resolve: resolve as (v: unknown) => void, reject, timer, lid });
      this.post({ t: "call", id, to: lid, fn, args });
    });
  }

  close(): void {
    this.role = "none";
    this.failPending("e2ee_unavailable");
    // Closed a moment later, so answers still in flight (e.g. to the
    // follower that asked this tab to sign out) get out.
    setTimeout(() => this.channel.close(), 1000);
  }

  private post(msg: Wire) {
    try {
      this.channel.postMessage(msg);
    } catch (err) {
      console.warn("[e2ee] tab message failed", err);
    }
  }

  /** Rejects calls that can't be answered any more (the leader changed). */
  private failPending(code: string, keepLeader?: string) {
    for (const [id, p] of this.pending) {
      if (keepLeader && p.lid === keepLeader) continue;
      clearTimeout(p.timer);
      this.pending.delete(id);
      p.reject(new ApiError(0, code, "the tab running encryption changed; try again"));
    }
  }

  private receive(msg: Wire) {
    switch (msg.t) {
      case "hello":
        if (this.role === "leader") this.post({ t: "state", lid: this.id, patch: this.handlers.snapshot() });
        return;
      case "state":
      case "event":
        if (this.role !== "follower") return;
        if (this.leader !== msg.lid) {
          this.leader = msg.lid;
          this.failPending("e2ee_tab_changed", msg.lid);
        }
        if (msg.t === "state") this.handlers.state(msg.patch);
        else this.handlers.event(msg.name, msg.data);
        return;
      case "call":
        if (this.role === "leader" && msg.to === this.id) void this.answer(msg.id, msg.fn, msg.args);
        return;
      case "reply": {
        const p = this.pending.get(msg.id);
        if (!p) return;
        clearTimeout(p.timer);
        this.pending.delete(msg.id);
        if (msg.ok) p.resolve(msg.value);
        else
          p.reject(
            msg.error.code !== undefined
              ? new ApiError(msg.error.status ?? 0, msg.error.code, msg.error.message)
              : new Error(msg.error.message),
          );
      }
    }
  }

  private async answer(id: string, fn: string, args: unknown[]) {
    try {
      const value = await this.handlers.call(fn, args);
      this.post({ t: "reply", id, ok: true, value });
    } catch (err) {
      const error =
        err instanceof ApiError
          ? { status: err.status, code: err.code, message: err.message }
          : { message: err instanceof Error ? err.message : String(err) };
      this.post({ t: "reply", id, ok: false, error });
    }
  }
}

/**
 * The changes between two versions of the shared state: changed top-level
 * fields, and for `decrypted` (large) only the changed entries.
 */
export function diffState(prev: Record<string, unknown>, next: Record<string, unknown>): StatePatch | null {
  const fields: Record<string, unknown> = {};
  let changed = false;
  let decrypted: StatePatch["decrypted"];
  for (const key of Object.keys(next)) {
    if (prev[key] === next[key]) continue;
    if (key === "decrypted") {
      const a = (prev[key] ?? {}) as Record<string, unknown>;
      const b = next[key] as Record<string, unknown>;
      const set: Record<string, unknown> = {};
      for (const k of Object.keys(b)) if (a[k] !== b[k]) set[k] = b[k];
      const del = Object.keys(a).filter((k) => !(k in b));
      if (Object.keys(set).length || del.length) decrypted = { set, del };
      continue;
    }
    fields[key] = next[key];
    changed = true;
  }
  if (!changed && !decrypted) return null;
  return decrypted ? { fields, decrypted } : { fields };
}

/** Applies a patch to the follower's state. */
export function applyPatch<S extends Record<string, unknown>>(state: S, patch: StatePatch): Partial<S> {
  const out: Record<string, unknown> = { ...patch.fields };
  if (patch.decrypted) {
    const base = patch.full ? {} : { ...(state.decrypted as Record<string, unknown>) };
    for (const k of patch.decrypted.del) delete base[k];
    Object.assign(base, patch.decrypted.set);
    out.decrypted = base;
  }
  return out as Partial<S>;
}
