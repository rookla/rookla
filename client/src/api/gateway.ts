import { ApiError, type ApiClient } from "./client";
import type { ServerEvent } from "./types";

export type GatewayStatus = "connecting" | "connected" | "reconnecting" | "closed";

const INVALID_TOKEN = 4004;
/** Logout, password change or suspension: do not reconnect. */
const SESSION_REVOKED = 4005;
const MAX_BACKOFF_MS = 30_000;
/** A connection that isn't ready after this long is given up. */
const CONNECT_TIMEOUT_MS = 20_000;

/**
 * Real-time connection with automatic reconnect (exponential backoff with
 * jitter). After every (re)connect the server sends a full READY snapshot,
 * so the client never has to replay missed events.
 */
export class Gateway {
  private ws: WebSocket | null = null;
  private heartbeat: ReturnType<typeof setInterval> | null = null;
  private retry: ReturnType<typeof setTimeout> | null = null;
  private connectTimer: ReturnType<typeof setTimeout> | null = null;
  private attempts = 0;
  private stopped = false;

  private ready = false;

  constructor(
    private readonly api: ApiClient,
    private readonly onEvent: (event: ServerEvent) => void,
    private readonly onStatus: (status: GatewayStatus) => void,
    /** My online status, announced on identify. */
    private readonly presence: () => string = () => "online",
  ) {}

  /** Changes my online status on this server. */
  setPresence(status: string) {
    if (this.ready && this.ws?.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ op: "presence", d: { status } }));
    }
  }

  start() {
    this.stopped = false;
    void this.connect();
  }

  /** Reconnects now instead of waiting for the next scheduled attempt. */
  retryNow() {
    // Only while waiting for a scheduled attempt, not during one.
    if (this.stopped || !this.retry) return;
    clearTimeout(this.retry);
    void this.connect();
  }

  /**
   * Drops the connection and reconnects, so the next READY replaces state
   * the client could not bring up to date otherwise.
   */
  resync() {
    if (this.stopped || !this.ws) return;
    this.ws.close(1000);
  }

  stop() {
    this.stopped = true;
    if (this.retry) clearTimeout(this.retry);
    this.cleanup();
    this.ws?.close(1000);
    this.ws = null;
    this.onStatus("closed");
  }

  private cleanup() {
    this.ready = false;
    if (this.heartbeat) clearInterval(this.heartbeat);
    this.heartbeat = null;
    if (this.connectTimer) clearTimeout(this.connectTimer);
    this.connectTimer = null;
  }

  /**
   * Leaves a connection that no longer answers. Its close event could take
   * minutes to come (the other side is gone), so don't wait for it.
   */
  private abandon(ws: WebSocket) {
    if (this.stopped || this.ws !== ws) return;
    this.cleanup();
    this.ws = null;
    ws.close();
    this.scheduleReconnect();
  }

  private async connect() {
    this.retry = null;
    this.onStatus(this.attempts === 0 ? "connecting" : "reconnecting");
    let token: string;
    try {
      token = await this.api.getAccessToken();
    } catch (err) {
      if (this.stopped) return;
      if (err instanceof ApiError && err.status === 401) {
        // Session lost; ApiClient notifies the app.
        this.stop();
        return;
      }
      // Server unreachable (offline, down, DNS): keep trying.
      this.scheduleReconnect();
      return;
    }
    if (this.stopped) return;

    const url = `${this.api.apiBaseUrl.replace(/^http/, "ws")}/gateway`;
    const ws = new WebSocket(url);
    this.ws = ws;
    this.connectTimer = setTimeout(() => this.abandon(ws), CONNECT_TIMEOUT_MS);
    let answered = true;

    ws.onopen = () => ws.send(JSON.stringify({ op: "identify", d: { token, status: this.presence() } }));
    ws.onmessage = (msg) => {
      let event: ServerEvent;
      try {
        event = JSON.parse(String(msg.data)) as ServerEvent;
      } catch {
        return;
      }
      // Late messages of a connection given up.
      if (this.ws !== ws) return;
      if (event.t === "HEARTBEAT_ACK") answered = true;
      if (event.t === "READY") {
        this.attempts = 0;
        this.onStatus("connected");
        this.cleanup();
        this.ready = true;
        this.heartbeat = setInterval(() => {
          if (!answered) {
            this.abandon(ws);
            return;
          }
          answered = false;
          ws.send(JSON.stringify({ op: "heartbeat" }));
        }, event.d.heartbeat_interval_ms);
      }
      this.onEvent(event);
    };
    ws.onclose = (ev) => {
      // The timers belong to the current connection.
      if (this.stopped || this.ws !== ws) return;
      this.cleanup();
      if (ev.code === SESSION_REVOKED) {
        this.stop();
        this.api.invalidateSession();
        return;
      }
      if (ev.code === INVALID_TOKEN) {
        // The access token expired between fetch and identify, or the
        // server no longer accepts its signature (key rotation): get a new one.
        this.api.dropAccessToken(token);
        this.attempts = Math.max(this.attempts, 1);
      }
      this.scheduleReconnect();
    };
  }

  private scheduleReconnect() {
    this.attempts += 1;
    const base = Math.min(MAX_BACKOFF_MS, 500 * 2 ** this.attempts);
    const delay = base / 2 + Math.random() * (base / 2);
    this.onStatus("reconnecting");
    this.retry = setTimeout(() => void this.connect(), delay);
  }
}
