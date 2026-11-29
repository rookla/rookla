import type {
  Channel,
  Guild,
  OverwriteKind,
  Role,
  ErrorBody,
  GuildDetail,
  Invite,
  Member,
  Message,
  TokenResponse,
  User,
} from "./types";

/** An error response from the server. `code` is stable and translatable. */
export class ApiError extends Error {
  constructor(
    public readonly status: number,
    public readonly code: string,
    message: string,
    /** Seconds to wait before retrying (429 responses). */
    public readonly retryAfter?: number,
  ) {
    super(message);
  }
}

export interface StoredSession {
  serverUrl: string;
  apiBaseUrl: string;
  refreshToken: string;
}

const SESSION_KEY = "opencom.session";

export function loadSession(): StoredSession | null {
  try {
    const raw = localStorage.getItem(SESSION_KEY);
    return raw ? (JSON.parse(raw) as StoredSession) : null;
  } catch {
    return null;
  }
}

function saveSession(session: StoredSession | null) {
  try {
    if (session) localStorage.setItem(SESSION_KEY, JSON.stringify(session));
    else localStorage.removeItem(SESSION_KEY);
  } catch {
    // Storage unavailable (private mode): the session lasts for this tab only.
  }
}

/** Runs `fn` exclusively across tabs if the Web Locks API is available. */
async function withLock<T>(name: string, fn: () => Promise<T>): Promise<T> {
  if (typeof navigator !== "undefined" && navigator.locks) {
    return navigator.locks.request(name, fn);
  }
  return fn();
}

/**
 * HTTP client for one server. Keeps the access token in memory only and the
 * single-use refresh token in localStorage, and refreshes transparently.
 */
export class ApiClient {
  private accessToken: string | null = null;
  private accessExpiresAt = 0;
  private refreshing: Promise<void> | null = null;
  onSessionLost: () => void = () => {};

  constructor(
    public readonly serverUrl: string,
    public readonly apiBaseUrl: string,
    private refreshToken: string | null = null,
  ) {}

  get isAuthenticated(): boolean {
    return this.refreshToken !== null;
  }

  private acceptTokens(tokens: TokenResponse) {
    this.accessToken = tokens.access_token;
    // Refresh one minute early to avoid racing the expiry.
    this.accessExpiresAt = Date.now() + (tokens.expires_in - 60) * 1000;
    this.refreshToken = tokens.refresh_token;
    saveSession({
      serverUrl: this.serverUrl,
      apiBaseUrl: this.apiBaseUrl,
      refreshToken: tokens.refresh_token,
    });
  }

  /** Called when the server revoked this session (e.g. logout elsewhere). */
  invalidateSession() {
    this.clearSession();
  }

  private clearSession() {
    this.accessToken = null;
    this.refreshToken = null;
    saveSession(null);
    this.onSessionLost();
  }

  /** Returns a valid access token, refreshing if needed. */
  async getAccessToken(): Promise<string> {
    if (this.accessToken && Date.now() < this.accessExpiresAt) return this.accessToken;
    await this.refresh();
    if (!this.accessToken) throw new ApiError(401, "unauthorized", "not logged in");
    return this.accessToken;
  }

  private refresh(): Promise<void> {
    // One refresh at a time per tab, and across tabs via a lock, because
    // refresh tokens are single use: reusing one revokes the session.
    this.refreshing ??= withLock("opencom.refresh", async () => {
      // Another tab may have rotated the token meanwhile.
      const stored = loadSession();
      if (stored && stored.apiBaseUrl === this.apiBaseUrl) {
        this.refreshToken = stored.refreshToken;
      }
      if (!this.refreshToken) throw new ApiError(401, "unauthorized", "not logged in");
      try {
        const tokens = await this.raw<TokenResponse>("POST", "/auth/refresh", {
          refresh_token: this.refreshToken,
        });
        this.acceptTokens(tokens);
      } catch (err) {
        if (err instanceof ApiError && err.status === 401) this.clearSession();
        throw err;
      }
    }).finally(() => {
      this.refreshing = null;
    });
    return this.refreshing;
  }

  private async raw<T>(
    method: string,
    path: string,
    body?: unknown,
    token?: string,
  ): Promise<T> {
    const headers: Record<string, string> = { Accept: "application/json" };
    if (body !== undefined) headers["Content-Type"] = "application/json";
    if (token) headers.Authorization = `Bearer ${token}`;
    const res = await fetch(`${this.apiBaseUrl}${path}`, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
      credentials: "omit",
    });
    if (res.status === 204) return undefined as T;
    const text = await res.text();
    const data: unknown = text ? JSON.parse(text) : undefined;
    if (!res.ok) {
      const err = (data ?? {}) as Partial<ErrorBody>;
      const retry = Number(res.headers.get("Retry-After"));
      throw new ApiError(
        res.status,
        err.code ?? "unknown_error",
        err.message ?? res.statusText,
        Number.isFinite(retry) && retry > 0 ? retry : undefined,
      );
    }
    return data as T;
  }

  /** Authenticated request; retries once after refreshing on 401. */
  async request<T>(method: string, path: string, body?: unknown): Promise<T> {
    const token = await this.getAccessToken();
    try {
      return await this.raw<T>(method, path, body, token);
    } catch (err) {
      if (err instanceof ApiError && err.status === 401 && err.code === "unauthorized") {
        this.accessToken = null;
        return this.raw<T>(method, path, body, await this.getAccessToken());
      }
      throw err;
    }
  }

  // ------------------------------------------------------------ auth

  async register(username: string, password: string, displayName?: string): Promise<User> {
    const tokens = await this.raw<TokenResponse>("POST", "/auth/register", {
      username,
      password,
      display_name: displayName || null,
    });
    this.acceptTokens(tokens);
    return tokens.user;
  }

  async login(username: string, password: string): Promise<User> {
    const tokens = await this.raw<TokenResponse>("POST", "/auth/login", { username, password });
    this.acceptTokens(tokens);
    return tokens.user;
  }

  async logout(): Promise<void> {
    const token = this.refreshToken;
    this.accessToken = null;
    this.refreshToken = null;
    saveSession(null);
    if (token) {
      await this.raw("POST", "/auth/logout", { refresh_token: token }).catch(() => {});
    }
  }

  // ------------------------------------------------------- resources

  updateGuild = (guildId: string, name: string) =>
    this.request<Guild>("PATCH", `/guilds/${guildId}`, { name });
  getGuild = (guildId: string) => this.request<GuildDetail>("GET", `/guilds/${guildId}`);
  createGuild = (name: string) => this.request<GuildDetail>("POST", "/guilds", { name });
  leaveGuild = (guildId: string) =>
    this.request<void>("DELETE", `/guilds/${guildId}/members/@me`);
  deleteGuild = (guildId: string) => this.request<void>("DELETE", `/guilds/${guildId}`);
  members = (guildId: string) => this.request<Member[]>("GET", `/guilds/${guildId}/members`);

  createRole = (guildId: string, name: string, permissions = "0") =>
    this.request<Role>("POST", `/guilds/${guildId}/roles`, { name, permissions });
  updateRole = (guildId: string, roleId: string, patch: { name?: string; permissions?: string }) =>
    this.request<Role>("PATCH", `/guilds/${guildId}/roles/${roleId}`, patch);
  deleteRole = (guildId: string, roleId: string) =>
    this.request<void>("DELETE", `/guilds/${guildId}/roles/${roleId}`);
  assignRole = (guildId: string, userId: string, roleId: string) =>
    this.request<void>("PUT", `/guilds/${guildId}/members/${userId}/roles/${roleId}`);
  unassignRole = (guildId: string, userId: string, roleId: string) =>
    this.request<void>("DELETE", `/guilds/${guildId}/members/${userId}/roles/${roleId}`);

  updateChannel = (channelId: string, patch: { name?: string; topic?: string }) =>
    this.request<Channel>("PATCH", `/channels/${channelId}`, patch);
  setOverwrite = (channelId: string, targetId: string, kind: OverwriteKind, allow: string, deny: string) =>
    this.request<Channel>("PUT", `/channels/${channelId}/overwrites/${targetId}`, { kind, allow, deny });
  deleteOverwrite = (channelId: string, targetId: string) =>
    this.request<Channel>("DELETE", `/channels/${channelId}/overwrites/${targetId}`);

  createChannel = (guildId: string, name: string, topic?: string) =>
    this.request<Channel>("POST", `/guilds/${guildId}/channels`, { name, topic: topic || null });
  deleteChannel = (channelId: string) => this.request<void>("DELETE", `/channels/${channelId}`);

  createInvite = (guildId: string, maxAgeSecs?: number, maxUses?: number) =>
    this.request<Invite>("POST", `/guilds/${guildId}/invites`, {
      max_age_secs: maxAgeSecs ?? null,
      max_uses: maxUses ?? null,
    });
  previewInvite = (code: string) =>
    this.request<Invite>("GET", `/invites/${encodeURIComponent(code)}`);
  acceptInvite = (code: string) =>
    this.request<GuildDetail>("POST", `/invites/${encodeURIComponent(code)}`);

  openDm = (recipient: string) =>
    this.request<Channel>("POST", "/users/@me/channels", { recipient });

  history = (channelId: string, before?: string, limit = 50) => {
    const q = new URLSearchParams({ limit: String(limit) });
    if (before) q.set("before", before);
    return this.request<Message[]>("GET", `/channels/${channelId}/messages?${q}`);
  };
  sendMessage = (channelId: string, content: string, nonce?: string) =>
    this.request<Message>("POST", `/channels/${channelId}/messages`, { content, nonce });
  editMessage = (channelId: string, messageId: string, content: string) =>
    this.request<Message>("PATCH", `/channels/${channelId}/messages/${messageId}`, { content });
  deleteMessage = (channelId: string, messageId: string) =>
    this.request<void>("DELETE", `/channels/${channelId}/messages/${messageId}`);
}
