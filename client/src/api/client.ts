import type {
  Channel,
  ChannelViewers,
  ChannelCategory,
  ChannelKind,
  ChannelPlacement,
  Guild,
  GuildChanges,
  OverwriteKind,
  Role,
  ErrorBody,
  GuildDetail,
  GuildRef,
  Invite,
  LinkPreview,
  Member,
  Message,
  NotificationLevel,
  PublicGuild,
  NotificationSetting,
  FederationTokenResponse,
  RemoteDm,
  TokenResponse,
  User,
  SelfVoiceState,
  VoiceJoinResponse,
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
  /** Server name as published in its discovery document. */
  serverName?: string;
  /** The account's user id on that server (missing in older entries). */
  userId?: string;
  /** Sessions at other servers: the home account they belong to. */
  owner?: string;
}

/** Storage key of the home session (the account the user logged in with). */
export const HOME_SESSION_KEY = "rookla.session";
const REMOTES_KEY = "rookla.remotes";

/** Storage key of the session at another server, opened via federation. */
export function remoteSessionKey(serverName: string): string {
  return `rookla.remote:${serverName}`;
}

export function loadSession(key: string = HOME_SESSION_KEY): StoredSession | null {
  try {
    const raw = localStorage.getItem(key);
    return raw ? (JSON.parse(raw) as StoredSession) : null;
  } catch {
    return null;
  }
}

/** Returns whether the change reached the storage. */
function saveSession(key: string, session: StoredSession | null): boolean {
  try {
    if (session) localStorage.setItem(key, JSON.stringify(session));
    else localStorage.removeItem(key);
    return true;
  } catch {
    // Storage unavailable (private mode): the session lasts for this tab only.
    return false;
  }
}

/** Server names with a stored federated session. */
export function listRemoteServers(): string[] {
  try {
    const raw = localStorage.getItem(REMOTES_KEY);
    const list: unknown = raw ? JSON.parse(raw) : [];
    return Array.isArray(list) ? list.filter((s): s is string => typeof s === "string") : [];
  } catch {
    return [];
  }
}

export function setRemoteServers(servers: string[]) {
  try {
    localStorage.setItem(REMOTES_KEY, JSON.stringify([...new Set(servers)]));
  } catch {
    // Not important: remote sessions are re-established on demand.
  }
}

/** Removes all stored remote sessions (on logout). */
export function clearRemoteSessions() {
  for (const server of listRemoteServers()) saveSession(remoteSessionKey(server), null);
  setRemoteServers([]);
}

/**
 * How long an answer may take. The server gives up after 30 s itself, so
 * whatever takes longer is a dead connection; without a limit a hanging
 * refresh would block every tab.
 */
const REQUEST_TIMEOUT_MS = 45_000;
const DOWNLOAD_TIMEOUT_MS = 10 * 60_000;

let warnedNoLocks = false;

/**
 * Runs `fn` exclusively across tabs if the Web Locks API is available.
 * Without it two tabs may rotate the same refresh token at once, which the
 * server treats as reuse and answers by signing both out; that's warned
 * about once (E2EE refuses to run in such browsers, see store/e2ee.ts).
 */
async function withLock<T>(name: string, fn: () => Promise<T>): Promise<T> {
  if (typeof navigator !== "undefined" && navigator.locks) {
    return navigator.locks.request(name, fn);
  }
  if (!warnedNoLocks) {
    warnedNoLocks = true;
    console.warn("[session] no Web Locks: using several tabs at once may sign them out");
  }
  return fn();
}

export interface LoginExtra {
  twoFactorCode?: string;
  newPassword?: string;
}

/**
 * HTTP client for one server. Keeps the access token in memory only and the
 * single-use refresh token in localStorage, and refreshes transparently.
 */
export class ApiClient {
  private accessToken: string | null = null;
  private accessExpiresAt = 0;
  private refreshing: Promise<void> | null = null;
  /**
   * Whether the refresh token is in the storage (shared with other tabs).
   * If it was and is gone, another tab signed out.
   */
  private persisted: boolean;
  /**
   * Another account signed in with this browser: its session is in the
   * storage now. This client goes on with its own tokens, in memory only.
   */
  private replaced = false;
  private userId: string | undefined;
  private readonly owner: string | undefined;
  onSessionLost: () => void = () => {};
  /** Another account took this session's place in the storage. */
  onReplaced: () => void = () => {};

  constructor(
    public readonly serverUrl: string,
    public readonly apiBaseUrl: string,
    private refreshToken: string | null = null,
    /** Server name from discovery; used in handles and as store key. */
    public readonly serverName: string = new URL(apiBaseUrl).host,
    /** Where this session's refresh token is persisted. */
    private readonly storageKey: string = HOME_SESSION_KEY,
    /** Whose session it is, as far as known (see `StoredSession`). */
    identity: Pick<StoredSession, "userId" | "owner"> = {},
  ) {
    this.userId = identity.userId;
    this.owner = identity.owner;
    // A token passed in comes from the storage.
    this.persisted = refreshToken !== null;
  }

  get isAuthenticated(): boolean {
    return this.refreshToken !== null;
  }

  /** Names the account, to tell whose sessions at other servers are stored. */
  get account(): string | undefined {
    return this.userId && `${this.userId}@${this.serverName}`;
  }

  /** Whether a stored session is another account's (or at another server). */
  private isForeign(stored: StoredSession): boolean {
    const differs = (a?: string, b?: string) => a !== undefined && b !== undefined && a !== b;
    return (
      stored.apiBaseUrl !== this.apiBaseUrl ||
      differs(stored.userId, this.userId) ||
      differs(stored.owner, this.owner)
    );
  }

  /** Notices when another account's session replaced this one in the storage. */
  checkReplaced(): boolean {
    if (this.replaced || !this.persisted) return this.replaced;
    const stored = loadSession(this.storageKey);
    if (stored && this.isForeign(stored)) {
      this.replaced = true;
      this.persisted = false;
      this.onReplaced();
    }
    return this.replaced;
  }

  /** Removes this session from the storage, but never another account's. */
  private removeStored() {
    const stored = loadSession(this.storageKey);
    if (!this.replaced && !(stored && this.isForeign(stored))) saveSession(this.storageKey, null);
  }

  private acceptTokens(tokens: TokenResponse) {
    this.accessToken = tokens.access_token;
    // Refresh one minute early to avoid racing the expiry.
    this.accessExpiresAt = Date.now() + (tokens.expires_in - 60) * 1000;
    this.refreshToken = tokens.refresh_token;
    this.userId = tokens.user.id;
    if (this.replaced) return;
    this.persisted = saveSession(this.storageKey, {
      serverUrl: this.serverUrl,
      apiBaseUrl: this.apiBaseUrl,
      refreshToken: tokens.refresh_token,
      serverName: this.serverName,
      userId: this.userId,
      ...(this.owner ? { owner: this.owner } : {}),
    });
  }

  /** Called when the server revoked this session (e.g. logout elsewhere). */
  invalidateSession() {
    this.clearSession();
  }

  private clearSession() {
    this.accessToken = null;
    this.refreshToken = null;
    this.persisted = false;
    this.removeStored();
    this.onSessionLost();
  }

  /**
   * Forgets the access token the server just rejected (for example after
   * it rotated its signing key), so the next call refreshes it.
   */
  dropAccessToken(rejected: string) {
    if (this.accessToken === rejected) this.accessToken = null;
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
    this.refreshing ??= withLock(`rookla.refresh:${this.storageKey}`, async () => {
      // Another tab may have rotated the token meanwhile.
      if (this.persisted && !this.checkReplaced()) {
        const stored = loadSession(this.storageKey);
        if (stored) {
          this.refreshToken = stored.refreshToken;
          this.userId ??= stored.userId;
        } else {
          // Another tab signed out (maybe offline, so the server may still
          // accept the token): this tab must not refresh and bring it back.
          this.clearSession();
        }
      }
      if (!this.refreshToken) throw new ApiError(401, "unauthorized", "not logged in");
      try {
        const tokens = await this.raw<TokenResponse>("POST", "/auth/refresh", {
          refresh_token: this.refreshToken,
        });
        // Someone may have signed in while the request was under way.
        this.checkReplaced();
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
    let res: Response;
    let text: string;
    try {
      res = await fetch(`${this.apiBaseUrl}${path}`, {
        method,
        headers,
        body: body === undefined ? undefined : JSON.stringify(body),
        credentials: "omit",
        signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
      });
      if (res.status === 204) return undefined as T;
      text = await res.text();
    } catch (err) {
      if (err instanceof DOMException && err.name === "TimeoutError") {
        throw new ApiError(0, "server_unavailable", "no answer in time");
      }
      throw err;
    }
    let data: unknown;
    try {
      data = text ? JSON.parse(text) : undefined;
    } catch {
      // Not from the server: a proxy's error page, a hotspot's login page.
      throw new ApiError(res.status, res.ok ? "invalid_response" : "server_unavailable", res.statusText);
    }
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

  /** Authenticated GET of binary data (e.g. proxied images). */
  async requestBlob(path: string): Promise<Blob> {
    const get = async (token: string) =>
      fetch(`${this.apiBaseUrl}${path}`, {
        headers: { Authorization: `Bearer ${token}` },
        credentials: "omit",
        signal: AbortSignal.timeout(DOWNLOAD_TIMEOUT_MS),
      });
    let res = await get(await this.getAccessToken());
    if (res.status === 401) {
      this.accessToken = null;
      res = await get(await this.getAccessToken());
    }
    if (!res.ok) throw new ApiError(res.status, "request_failed", res.statusText);
    return res.blob();
  }

  // ------------------------------------------------------------ auth

  async register(username: string, password: string, displayName?: string, invite?: string): Promise<User> {
    const tokens = await this.raw<TokenResponse>("POST", "/auth/register", {
      username,
      password,
      display_name: displayName || null,
      ...(invite ? { invite } : {}),
    });
    this.acceptTokens(tokens);
    return tokens.user;
  }

  /**
   * `extra.twoFactorCode` answers `two_factor_required`, `extra.newPassword`
   * answers `password_change_required` (a temporary password).
   */
  async login(username: string, password: string, extra: LoginExtra = {}): Promise<User> {
    const tokens = await this.raw<TokenResponse>("POST", "/auth/login", {
      username,
      password,
      ...(extra.twoFactorCode ? { two_factor_code: extra.twoFactorCode } : {}),
      ...(extra.newPassword ? { new_password: extra.newPassword } : {}),
    });
    this.acceptTokens(tokens);
    return tokens.user;
  }

  /** Sets a new password with an operator's reset link; returns the username. */
  async resetPassword(token: string, newPassword: string): Promise<string> {
    const res = await this.raw<{ username: string }>("POST", "/auth/password-reset", {
      token,
      new_password: newPassword,
    });
    return res.username;
  }

  async logout(): Promise<void> {
    const token = this.refreshToken;
    this.accessToken = null;
    this.refreshToken = null;
    this.persisted = false;
    this.removeStored();
    if (token) {
      await this.raw("POST", "/auth/logout", { refresh_token: token }).catch(() => {});
    }
  }

  /**
   * Ends a session nobody wants any more (it finished opening after
   * sign-out) without touching a newer session in the storage.
   */
  async discard(): Promise<void> {
    const token = this.refreshToken;
    this.accessToken = null;
    this.refreshToken = null;
    this.persisted = false;
    if (!token) return;
    if (loadSession(this.storageKey)?.refreshToken === token) saveSession(this.storageKey, null);
    await this.raw("POST", "/auth/logout", { refresh_token: token }).catch(() => {});
  }

  // ------------------------------------------------------ federation

  /** Home server: a short-lived token proving my identity to `audience`. */
  federationToken = (audience: string) =>
    this.request<FederationTokenResponse>("POST", "/federation/token", { audience });

  /** Other server: exchanges a federation token for a session there. */
  async federatedLogin(token: string): Promise<User> {
    const tokens = await this.raw<TokenResponse>("POST", "/federation/session", { token });
    this.acceptTokens(tokens);
    return tokens.user;
  }

  remoteDms = () => this.request<RemoteDm[]>("GET", "/users/@me/remote-dms");
  typing = (channelId: string) => this.request<void>("POST", `/channels/${channelId}/typing`);
  /** Other servers this account has sessions on (home server only). */
  federatedServers = () => this.request<string[]>("GET", "/users/@me/federated-servers");
  forgetFederatedServer = (server: string) =>
    this.request<void>("DELETE", `/users/@me/federated-servers/${encodeURIComponent(server)}`);

  // ------------------------------------------------------- resources

  updateGuild = (guildId: string, changes: GuildChanges) =>
    this.request<Guild>("PATCH", `/guilds/${guildId}`, changes);
  /** The server's public guilds, largest first. */
  publicGuilds = (query?: string) =>
    this.request<PublicGuild[]>(
      "GET",
      `/guilds/public${query ? `?query=${encodeURIComponent(query)}` : ""}`,
    );
  /** Joins a public guild. */
  joinPublicGuild = (guildId: string) =>
    this.request<GuildDetail>("PUT", `/guilds/${guildId}/members/@me`);
  /** Hands the guild over to another member (owner only). */
  transferGuild = (guildId: string, ownerId: string) =>
    this.request<Guild>("PATCH", `/guilds/${guildId}`, { owner_id: ownerId });
  getGuild = (guildId: string) => this.request<GuildDetail>("GET", `/guilds/${guildId}`);
  createGuild = (name: string) => this.request<GuildDetail>("POST", "/guilds", { name });
  leaveGuild = (guildId: string) =>
    this.request<void>("DELETE", `/guilds/${guildId}/members/@me`);
  deleteGuild = (guildId: string) => this.request<void>("DELETE", `/guilds/${guildId}`);
  /** One page of a guild's members, oldest first. */
  memberPage = (guildId: string, after: string | undefined, limit: number) =>
    this.request<Member[]>("GET", `/guilds/${guildId}/members?limit=${limit}${after ? `&after=${after}` : ""}`);
  /** Members whose username or display name starts with `query`. */
  searchMembers = (guildId: string, query: string) =>
    this.request<Member[]>("GET", `/guilds/${guildId}/members?query=${encodeURIComponent(query)}`);
  /** The given users' member entries (non-members are left out). */
  lookupMembers = (guildId: string, userIds: string[]) =>
    this.request<Member[]>("GET", `/guilds/${guildId}/members?ids=${userIds.join(",")}`);
  /** All members of a guild, loaded page by page. */
  members = (guildId: string) =>
    allPages((after) => this.request<Member[]>("GET", `/guilds/${guildId}/members${after ? `?after=${after}` : ""}`), memberCursor);

  createRole = (guildId: string, name: string, permissions = "0") =>
    this.request<Role>("POST", `/guilds/${guildId}/roles`, { name, permissions });
  updateRole = (
    guildId: string,
    roleId: string,
    patch: { name?: string; permissions?: string; mentionable?: boolean; color?: number },
  ) =>
    this.request<Role>("PATCH", `/guilds/${guildId}/roles/${roleId}`, patch);
  /** New order of all roles except @everyone, bottom to top. */
  reorderRoles = (guildId: string, roleIds: string[]) =>
    this.request<Role[]>("PATCH", `/guilds/${guildId}/roles`, { role_ids: roleIds });
  deleteRole = (guildId: string, roleId: string) =>
    this.request<void>("DELETE", `/guilds/${guildId}/roles/${roleId}`);
  assignRole = (guildId: string, userId: string, roleId: string) =>
    this.request<void>("PUT", `/guilds/${guildId}/members/${userId}/roles/${roleId}`);
  unassignRole = (guildId: string, userId: string, roleId: string) =>
    this.request<void>("DELETE", `/guilds/${guildId}/members/${userId}/roles/${roleId}`);

  /** `user_limit` 0 removes a voice channel's limit, `bitrate` 0 its bitrate. */
  updateChannel = (
    channelId: string,
    patch: { name?: string; topic?: string; user_limit?: number; bitrate?: number },
  ) =>
    this.request<Channel>("PATCH", `/channels/${channelId}`, patch);
  setOverwrite = (channelId: string, targetId: string, kind: OverwriteKind, allow: string, deny: string) =>
    this.request<Channel>("PUT", `/channels/${channelId}/overwrites/${targetId}`, { kind, allow, deny });
  deleteOverwrite = (channelId: string, targetId: string) =>
    this.request<Channel>("DELETE", `/channels/${channelId}/overwrites/${targetId}`);

  createChannel = (
    guildId: string,
    name: string,
    topic?: string,
    kind: ChannelKind = "text",
    categoryId: string | null = null,
  ) =>
    this.request<Channel>("POST", `/guilds/${guildId}/channels`, {
      name,
      topic: topic || null,
      kind,
      category_id: categoryId,
    });
  /** Moves channels; returns those that changed. */
  placeChannels = (guildId: string, placements: ChannelPlacement[]) =>
    this.request<Channel[]>("PATCH", `/guilds/${guildId}/channels`, placements);

  createCategory = (guildId: string, name: string) =>
    this.request<ChannelCategory>("POST", `/guilds/${guildId}/categories`, { name });
  renameCategory = (guildId: string, categoryId: string, name: string) =>
    this.request<ChannelCategory>("PATCH", `/guilds/${guildId}/categories/${categoryId}`, { name });
  /** New order of all categories, top to bottom. */
  reorderCategories = (guildId: string, categoryIds: string[]) =>
    this.request<ChannelCategory[]>("PATCH", `/guilds/${guildId}/categories`, { category_ids: categoryIds });
  /** Permissions the category's channels inherit; `null` if the edit hid it from me. */
  setCategoryOverwrite = (
    guildId: string,
    categoryId: string,
    targetId: string,
    kind: OverwriteKind,
    allow: string,
    deny: string,
  ) =>
    this.request<ChannelCategory | null>("PUT", `/guilds/${guildId}/categories/${categoryId}/overwrites/${targetId}`, {
      kind,
      allow,
      deny,
    });
  deleteCategoryOverwrite = (guildId: string, categoryId: string, targetId: string) =>
    this.request<ChannelCategory | null>("DELETE", `/guilds/${guildId}/categories/${categoryId}/overwrites/${targetId}`);
  deleteCategory = (guildId: string, categoryId: string) =>
    this.request<void>("DELETE", `/guilds/${guildId}/categories/${categoryId}`);

  removeGuildIcon = (guildId: string) => this.request<Guild>("DELETE", `/guilds/${guildId}/icon`);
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

  /** Replaces my order of the guild rail (home server only). */
  saveGuildOrder = (guilds: GuildRef[]) =>
    this.request<{ guilds: GuildRef[] }>("PUT", "/users/@me/guild-order", { guilds });
  /** Which members see a guild channel. */
  channelViewers = (channelId: string) => this.request<ChannelViewers>("GET", `/channels/${channelId}/viewers`);

  joinVoice = (channelId: string) =>
    this.request<VoiceJoinResponse>("POST", `/channels/${channelId}/voice`);
  disconnectVoice = (channelId: string, userId: string) =>
    this.request<void>("DELETE", `/channels/${channelId}/voice/${userId}`);
  /** Tells others whether my mic, sound, camera and screen share are on. */
  updateVoiceSelf = (channelId: string, state: SelfVoiceState) =>
    this.request<void>("PATCH", `/channels/${channelId}/voice/@me`, state);
  /** Declines the call of a DM; its participants get `CALL_DECLINE`. */
  declineCall = (channelId: string) => this.request<void>("POST", `/channels/${channelId}/voice/decline`);
  setServerMute = (guildId: string, userId: string, muted: boolean) =>
    this.request<void>("PATCH", `/guilds/${guildId}/members/${userId}/voice`, { muted });
  /** Moves a connected member to another voice channel (MOVE_MEMBERS). */
  moveVoiceMember = (guildId: string, userId: string, channelId: string) =>
    this.request<void>("POST", `/guilds/${guildId}/members/${userId}/voice/move`, { channel_id: channelId });

  openDm = (recipient: string) =>
    this.request<Channel>("POST", "/users/@me/channels", { recipient });
  /** Closes a DM: it leaves my list until someone writes or I open it again. */
  closeDm = (channelId: string) => this.request<void>("DELETE", `/users/@me/channels/${channelId}`);

  history = (channelId: string, before?: string, limit = 50) => {
    const q = new URLSearchParams({ limit: String(limit) });
    if (before) q.set("before", before);
    return this.request<Message[]>("GET", `/channels/${channelId}/messages?${q}`);
  };
  /** Searches the guild's unencrypted channels I can read, newest first. */
  searchMessages = (
    guildId: string,
    query: { q: string; channelId?: string; authorId?: string; before?: string; limit?: number },
  ) => {
    const q = new URLSearchParams({ q: query.q, limit: String(query.limit ?? 25) });
    if (query.channelId) q.set("channel_id", query.channelId);
    if (query.authorId) q.set("author_id", query.authorId);
    if (query.before) q.set("before", query.before);
    return this.request<Message[]>("GET", `/guilds/${guildId}/messages/search?${q}`);
  };
  sendMessage = (channelId: string, content: string, nonce?: string, attachments: string[] = []) =>
    this.request<Message>("POST", `/channels/${channelId}/messages`, { content, nonce, attachments });
  editMessage = (channelId: string, messageId: string, content: string) =>
    this.request<Message>("PATCH", `/channels/${channelId}/messages/${messageId}`, { content });
  deleteMessage = (channelId: string, messageId: string) =>
    this.request<void>("DELETE", `/channels/${channelId}/messages/${messageId}`);
  /** Metadata of a web page, fetched by this (home) server. */
  linkPreview = (url: string) =>
    this.request<LinkPreview>("GET", `/link-preview?url=${encodeURIComponent(url)}`);
  /** A preview image, proxied by this (home) server. */
  linkPreviewImage = (url: string) => this.requestBlob(`/link-preview/image?url=${encodeURIComponent(url)}`);
  /** Sets my notification setting for a guild or channel on this server. */
  setNotificationSetting = (targetId: string, level: NotificationLevel | null, muted: boolean) =>
    this.request<NotificationSetting>("PUT", `/users/@me/notification-settings/${targetId}`, { level, muted });
  /** Marks a channel read up to `messageId`. */
  ack = (channelId: string, messageId: string) =>
    this.request<void>("POST", `/channels/${channelId}/ack`, { message_id: messageId });
}

/** Server page size of user lists (members, bans). */
export const PAGE_SIZE = 1000;
/** Stop after this many pages (100,000 entries). */
const MAX_PAGES = 100;

/**
 * Where the page after an entry starts (the value of `after`). The time lets
 * the server find it even if the entry is gone by then.
 */
export const pageCursor = (id: string, time: string) => `${id}&after_time=${encodeURIComponent(time)}`;
export const memberCursor = (m: Member) => pageCursor(m.user.id, m.joined_at);

/** Loads a list the server returns in pages of `PAGE_SIZE`. */
export async function allPages<T>(load: (after?: string) => Promise<T[]>, cursorOf: (item: T) => string): Promise<T[]> {
  const all: T[] = [];
  let after: string | undefined;
  for (let i = 0; i < MAX_PAGES; i++) {
    const page = await load(after);
    all.push(...page);
    if (page.length < PAGE_SIZE) break;
    after = cursorOf(page[page.length - 1]!);
  }
  return all;
}
