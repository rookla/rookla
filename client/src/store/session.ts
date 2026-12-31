import { createContext, useContext } from "react";
import { create } from "zustand";

import {
  ApiClient,
  HOME_SESSION_KEY,
  clearRemoteSessions,
  listRemoteServers,
  loadSession,
  remoteSessionKey,
  setRemoteServers,
} from "../api/client";
import { fetchWellKnown, normalizeServerUrl } from "../api/discovery";
import { Gateway, type GatewayStatus } from "../api/gateway";
import type { ServerEvent } from "../api/types";
import { keyOf, selectedServer, serverOf, useChat } from "./chat";
import { handleE2eeEvent, setClientLookup, startE2ee, stopE2ee } from "./e2ee";
import { clearComposers } from "./composer";
import { clearDecorationImages } from "./decorations";
import { clearFiles } from "./files";
import { forgetMembers, membersAfterReady, recordMemberEvent } from "./members";
import { currentStatus, setPresenceBroadcast, usePresence } from "./presence";
import { forgetPushDevice } from "./push";
import { clearClosedRemoteDms, trackRemoteDms } from "./remoteDms";
import { useTyping } from "./typing";
import { forgetReviews, recordReviewEvent, refreshGuildReviews, resetReviews } from "./reviews";
import { forgetViewers, recordViewerEvent } from "./viewers";
import { followVoiceMove } from "./voice";
import { applyLocalMentions, clearLocalMentions, decryptUnread, forgetLocalMention, notifyMessage, onEncryptedMessage, onPushUndelivered } from "./notifications";

interface SessionState {
  /** Client of the home server (the account the user logged in with). */
  api: ApiClient | null;
  /** Clients of all connected servers by server name, including home. */
  clients: Record<string, ApiClient>;
  gateways: Record<string, Gateway>;
  /** Gateway status of the home server. */
  status: GatewayStatus;
  /** Gateway status per server. */
  statuses: Record<string, GatewayStatus>;
  /** Other servers that could not be reached, retried in the background. */
  remoteFailures: Record<string, RemoteFailure>;
  /** Another tab signed in with another account, which this tab now uses. */
  accountReplaced: boolean;
  /** Retries a failed server right away. */
  retryRemote: (server: string) => void;
  /** Reconnects to the home server right away (while it is unreachable). */
  retryHome: () => void;
  /** Restores stored sessions on startup. */
  restore: () => void;
  /** Discovers the server and logs in or registers. */
  signIn: (opts: {
    serverUrl: string;
    username: string;
    password: string;
    displayName?: string;
    register: boolean;
    /** Registration invite code (invite-only servers). */
    invite?: string;
    /** TOTP or recovery code, after `two_factor_required`. */
    twoFactorCode?: string;
    /** Replaces a temporary password, after `password_change_required`. */
    newPassword?: string;
  }) => Promise<void>;
  /** Uses an operator's reset link; returns the account's username. */
  resetPassword: (serverUrl: string, token: string, newPassword: string) => Promise<string>;
  signOut: () => Promise<void>;
  /**
   * Returns a client for another server, opening a federated session
   * there (via a token from the home server) if needed.
   */
  connectRemote: (server: string) => Promise<ApiClient>;
}

/** How long signing out waits for servers before finishing locally. */
const SIGN_OUT_WAIT_MS = 5000;

/** Waits for `promise` (ignoring its outcome), but at most `ms`. */
export function settleWithin(promise: Promise<unknown>, ms: number): Promise<void> {
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, ms);
    promise.then(
      () => {
        clearTimeout(timer);
        resolve();
      },
      () => {
        clearTimeout(timer);
        resolve();
      },
    );
  });
}

export interface RemoteFailure {
  attempts: number;
  /** When the next automatic attempt runs (ms epoch); null = given up. */
  retryAt: number | null;
  message: string;
}

/** Automatic attempts before waiting for the user to retry. */
const MAX_REMOTE_ATTEMPTS = 8;

/** Delay before retry `attempt` (1-based): 2 s, 6 s, 18 s, ... up to 5 min. */
export function remoteRetryDelay(attempt: number): number {
  return Math.min(2000 * 3 ** (attempt - 1), 5 * 60 * 1000);
}

const retryTimers = new Map<string, ReturnType<typeof setTimeout>>();

/** Servers reconnected on startup, checked once for leftover content. */
const restoring = new Set<string>();

/** In-flight remote connections, to avoid opening two sessions at once. */
const connecting = new Map<string, Promise<ApiClient>>();
/** Per guild (`server|id`): the newest reload after a permission change. */
const guildReloads = new Map<string, number>();
let reloadSeq = 0;

/**
 * Bumped by sign-out: a remote connection that started before must not
 * come back to life afterwards (or in the next account's session).
 */
let generation = 0;

/**
 * Reloads a guild after my permissions in it changed. Several changes in a
 * row each reload it: only the newest request's answer replaces the guild,
 * an older one arriving late must not.
 */
export async function reloadGuild(api: Pick<ApiClient, "getGuild">, server: string, guildId: string): Promise<void> {
  const key = keyOf(server, guildId);
  const seq = ++reloadSeq;
  guildReloads.set(key, seq);
  const guild = await api.getGuild(guildId);
  // Left (GUILD_DELETE) or reconnected (READY) meanwhile: the answer is
  // older than what the store has now.
  if (guildReloads.get(key) === seq && useChat.getState().guilds[key]) {
    guildReloads.delete(key);
    useChat.getState().upsertGuild(guild, server);
  }
}

/** The guild whose stored detail an event changes (what a reload replaces). */
function guildChangedBy(event: ServerEvent): string | null {
  switch (event.t) {
    case "GUILD_UPDATE":
      return event.d.id;
    case "CATEGORIES_UPDATE":
    case "CHANNEL_CREATE":
    case "CHANNEL_UPDATE":
    case "CHANNEL_DELETE":
    case "ROLE_CREATE":
    case "ROLE_UPDATE":
    case "ROLE_DELETE":
    case "MEMBER_ADD":
    case "MEMBER_UPDATE":
    case "MEMBER_REMOVE":
    case "VOICE_STATE_UPDATE":
    case "VOICE_STATE_REMOVE":
      return event.d.guild_id ?? null;
    default:
      return null;
  }
}

/**
 * The guild a pending reload must be repeated for, after `event` changed
 * it: the pending answer may have been read before the change and would
 * undo it (bring back a deleted channel, say). A new reload replaces it.
 */
export function guildToReloadAgain(server: string, event: ServerEvent): string | null {
  const guildId = guildChangedBy(event);
  return guildId && guildReloads.has(keyOf(server, guildId)) ? guildId : null;
}

/** Drops pending guild reloads of a server (READY) or of one guild. */
function cancelGuildReloads(server: string, guildId?: string): void {
  for (const key of [...guildReloads.keys()]) {
    if (guildId ? key === keyOf(server, guildId) : serverOf(key) === server) guildReloads.delete(key);
  }
}

/**
 * Whether I have nothing on another server anymore: no guild, no DM listed
 * and no DM hosted there (a closed one stays: it comes back when the other
 * side writes, and only that server can tell me).
 */
export function nothingLeftAt(server: string): boolean {
  const s = useChat.getState();
  return (
    !Object.values(s.guilds).some((g) => g.server === server) &&
    !Object.values(s.dms).some((d) => d.server === server) &&
    !s.remoteDms.some((d) => d.server === server)
  );
}

/** Thrown for a remote connection that finished after sign-out. */
class SignedOutError extends Error {
  constructor() {
    super("signed out");
  }
}

export const useSession = create<SessionState>((set, get) => {
  setPresenceBroadcast((status) => {
    for (const gateway of Object.values(get().gateways)) gateway.setPresence(status);
  });
  // Another tab signed out (perhaps offline, so the server didn't revoke
  // anything and this tab gets no SESSION_REVOKED): sign out here too.
  if (typeof window !== "undefined") {
    window.addEventListener("storage", (e) => {
      if (e.key !== HOME_SESSION_KEY && e.key !== null) return;
      if (e.newValue === null && get().api) void get().signOut();
      // Another account signed in: `onReplaced` signs this one out.
      else get().api?.checkReplaced();
    });
  }
  function onEvent(api: ApiClient, server: string, event: ServerEvent) {
    const chat = useChat.getState();
    const reloadAgain = guildToReloadAgain(server, event);
    chat.apply(event, server);
    recordMemberEvent(server, event);
    recordViewerEvent(server, event);
    recordReviewEvent(api, server, event);
    if (event.t === "READY") membersAfterReady(server);
    trackRemoteDms(api, server, event);
    if (event.t === "READY") cancelGuildReloads(server);
    else if (event.t === "GUILD_DELETE") cancelGuildReloads(server, event.d.id);
    if (event.t === "READY" && server === chat.homeServer) {
      void startE2ee(api, event.d.user.handle);
    }
    handleE2eeEvent(server, event);
    if (event.t === "READY") {
      applyLocalMentions(server);
      decryptUnread();
    }
    if (event.t === "READY") {
      usePresence.getState().ready(server, event.d.guilds, event.d.presences ?? []);
    } else if (event.t === "GUILD_CREATE") {
      usePresence.getState().guild(server, event.d);
    } else if (event.t === "PRESENCE_UPDATE") {
      usePresence.getState().update(server, event.d);
      return;
    }
    if (event.t === "VOICE_MOVE") {
      followVoiceMove(api, server, event.d);
      return;
    }
    if (event.t === "TYPING_START") {
      useTyping.getState().started(server, event.d.channel_id, event.d.user);
      return;
    }
    if (event.t === "MESSAGE_DELETE") forgetLocalMention(server, event.d.channel_id, event.d.id);
    if (event.t === "PUSH_UNDELIVERED") onPushUndelivered(server, event.d);
    if (event.t === "MESSAGE_CREATE") {
      notifyMessage(server, event.d);
      useTyping.getState().stopped(server, event.d.channel_id, event.d.author.id);
      onEncryptedMessage(server, event.d);
    }

    // My effective permissions may have changed: reload the guild.
    const myId = chat.meByServer[server]?.id;
    const guildId =
      event.t === "ROLE_UPDATE" || event.t === "ROLE_DELETE"
        ? event.d.guild_id
        : event.t === "MEMBER_UPDATE" && event.d.member.user.id === myId
          ? event.d.guild_id
          : reloadAgain;
    if (guildId) {
      reloadGuild(api, server, guildId)
        .then(() => refreshGuildReviews(api, keyOf(server, guildId)))
        // Without the new detail the sidebar and selection could show
        // channels I no longer see: reconnect for a fresh READY instead.
        .catch(() => get().gateways[server]?.resync());
    }

    // Another server where nothing is left (all guilds left, no DMs): log
    // out there and don't reconnect, so it can forget me. Checked when a
    // reconnect on startup finds nothing, and when the last guild or DM
    // there goes away.
    const emptied =
      (event.t === "READY" && restoring.delete(server)) ||
      event.t === "GUILD_DELETE" ||
      (event.t === "CHANNEL_DELETE" && !event.d.guild_id);
    if (emptied && server !== chat.homeServer && nothingLeftAt(server)) leaveServer(server, api);

    // DMs hosted elsewhere: connect to their servers so they show up.
    if (server === chat.homeServer) {
      const servers =
        event.t === "READY"
          ? (event.d.remote_dms ?? []).map((d) => d.server)
          : event.t === "REMOTE_DM_CREATE"
            ? [event.d.server]
            : [];
      for (const remote of new Set(servers)) ensureRemote(remote);
    }
  }

  function start(api: ApiClient, isHome: boolean) {
    const server = api.serverName;
    api.onSessionLost = () => {
      if (isHome) {
        void get().signOut();
        return;
      }
      // The federated session expired or was revoked: drop it and open a
      // new one with a fresh federation token.
      stopServer(server);
      ensureRemote(server);
    };
    // Signs out here and goes on with the account that is stored now.
    if (isHome) api.onReplaced = () => void get().signOut();
    const gateway = new Gateway(
      api,
      (event) => onEvent(api, server, event),
      (status) =>
        set((s) => ({
          statuses: { ...s.statuses, [server]: status },
          ...(isHome ? { status } : {}),
        })),
      currentStatus,
    );
    set((s) => ({
      clients: { ...s.clients, [server]: api },
      gateways: { ...s.gateways, [server]: gateway },
      ...(isHome ? { api } : {}),
    }));
    gateway.start();
  }

  /** Logs out of another server and stops reconnecting there. */
  function leaveServer(server: string, client: ApiClient) {
    stopServer(server);
    setRemoteServers(listRemoteServers().filter((s) => s !== server));
    void client.discard();
    get()
      .api?.forgetFederatedServer(server)
      .catch(() => {});
  }

  function stopServer(server: string) {
    get().gateways[server]?.stop();
    useChat.getState().dropServer(server);
    forgetMembers(server);
    forgetViewers(server);
    forgetReviews(server);
    set((s) => {
      const { [server]: _c, ...clients } = s.clients;
      const { [server]: _g, ...gateways } = s.gateways;
      const { [server]: _s, ...statuses } = s.statuses;
      void _c;
      void _g;
      void _s;
      return { clients, gateways, statuses };
    });
  }

  function startHome(api: ApiClient) {
    useChat.getState().setHomeServer(api.serverName);
    start(api, true);
    const reconnect = (servers: string[]) => {
      for (const server of servers) {
        if (server === api.serverName || get().clients[server] || retryTimers.has(server)) continue;
        restoring.add(server);
        ensureRemote(server);
      }
    };
    reconnect(listRemoteServers());
    // After a fresh login the local list is empty: ask the home server.
    api
      .federatedServers()
      .then(reconnect)
      .catch(() => {});
  }

  /** Connects to `server` in the background, retrying with backoff. */
  function ensureRemote(server: string) {
    const timer = retryTimers.get(server);
    if (timer) {
      clearTimeout(timer);
      retryTimers.delete(server);
    }
    const gen = generation;
    get()
      .connectRemote(server)
      .then(() => {
        if (gen !== generation || !get().remoteFailures[server]) return;
        set((s) => {
          const { [server]: _done, ...rest } = s.remoteFailures;
          void _done;
          return { remoteFailures: rest };
        });
      })
      .catch((err: unknown) => {
        if (gen !== generation || !get().api) return; // signed out meanwhile
        const attempts = (get().remoteFailures[server]?.attempts ?? 0) + 1;
        const delay = attempts < MAX_REMOTE_ATTEMPTS ? remoteRetryDelay(attempts) : null;
        set((s) => ({
          remoteFailures: {
            ...s.remoteFailures,
            [server]: {
              attempts,
              retryAt: delay === null ? null : Date.now() + delay,
              message: err instanceof Error ? err.message : String(err),
            },
          },
        }));
        if (delay !== null) retryTimers.set(server, setTimeout(() => ensureRemote(server), delay));
      });
  }

  async function openRemote(server: string): Promise<ApiClient> {
    const home = get().api;
    if (!home) throw new Error("not logged in");
    const gen = generation;
    const storageKey = remoteSessionKey(server);
    // Every await can outlast a sign-out; such a session is thrown away.
    const current = async (client: ApiClient) => {
      if (gen === generation) return client;
      await client.discard();
      throw new SignedOutError();
    };

    const owner = home.account;
    const stored = loadSession(storageKey);
    // Never one another home account opened.
    if (stored && (!stored.owner || !owner || stored.owner === owner)) {
      const client = new ApiClient(
        stored.serverUrl,
        stored.apiBaseUrl,
        stored.refreshToken,
        server,
        storageKey,
        { userId: stored.userId, owner: owner ?? stored.owner },
      );
      try {
        await client.getAccessToken();
        return await current(client);
      } catch (err) {
        if (err instanceof SignedOutError) throw err;
        // Stored session is no longer valid; open a new one below.
      }
    }

    // Remote servers use the same scheme as the home server (plain http
    // only happens in local development).
    const scheme = new URL(home.serverUrl).protocol;
    const serverUrl = `${scheme}//${server}`;
    const wellKnown = await fetchWellKnown(serverUrl);
    if (wellKnown.server_name.toLowerCase() !== server.toLowerCase()) {
      throw new Error("server name mismatch");
    }
    if (gen !== generation) throw new SignedOutError();
    const client = new ApiClient(serverUrl, wellKnown.api_base_url, null, server, storageKey, {
      owner: home.account,
    });
    const { token } = await home.federationToken(server);
    if (gen !== generation) throw new SignedOutError();
    await client.federatedLogin(token);
    await current(client);
    setRemoteServers([...listRemoteServers(), server]);
    return client;
  }

  async function endSession(): Promise<void> {
    generation += 1;
    connecting.clear();
    // Removes this device: a logged-out browser must not keep reading.
    await stopE2ee(true);
    const { api, clients, gateways } = get();
    for (const gateway of Object.values(gateways)) gateway.stop();
    // Logging out locally must work while servers are unreachable, so
    // don't wait long for them.
    await settleWithin(
      Promise.all([
        ...Object.values(clients)
          .filter((c) => c !== api)
          .map((c) => c.logout()),
        api?.logout(),
        forgetPushDevice(),
      ]),
      SIGN_OUT_WAIT_MS,
    );
    // Another account signed in from another tab meanwhile: the stored
    // sessions are its own.
    const next = loadSession();
    if (!next) clearRemoteSessions();
    for (const timer of retryTimers.values()) clearTimeout(timer);
    retryTimers.clear();
    restoring.clear();
    guildReloads.clear();
    clearClosedRemoteDms();
    clearLocalMentions();
    clearComposers();
    clearFiles();
    clearDecorationImages();
    resetReviews();
    for (const server of Object.keys(clients)) {
      forgetMembers(server);
      forgetViewers(server);
    }
    useChat.getState().reset();
    set({ api: null, clients: {}, gateways: {}, statuses: {}, status: "closed", remoteFailures: {} });
    if (next) {
      get().restore();
      set({ accountReplaced: `${next.userId}@${next.serverName}` !== api?.account });
    }
  }

  /** One sign-out at a time: a second one must not end the session that follows. */
  let signingOut: Promise<void> | null = null;

  return {
    api: null,
    accountReplaced: false,
    clients: {},
    gateways: {},
    status: "closed",
    statuses: {},
    remoteFailures: {},

    retryHome: () => {
      const api = get().api;
      if (api) get().gateways[api.serverName]?.retryNow();
    },

    retryRemote: (server) => {
      set((s) => ({
        remoteFailures: {
          ...s.remoteFailures,
          [server]: { attempts: 0, message: "", ...s.remoteFailures[server], retryAt: Date.now() },
        },
      }));
      ensureRemote(server);
    },

    restore: () => {
      if (get().api) return;
      const stored = loadSession();
      if (!stored) return;
      startHome(new ApiClient(stored.serverUrl, stored.apiBaseUrl, stored.refreshToken, stored.serverName, HOME_SESSION_KEY, stored));
    },

    signIn: async ({ serverUrl, username, password, displayName, register, invite, twoFactorCode, newPassword }) => {
      const url = normalizeServerUrl(serverUrl);
      const wellKnown = await fetchWellKnown(url);
      const api = new ApiClient(url, wellKnown.api_base_url, null, wellKnown.server_name);
      if (register) await api.register(username, password, displayName, invite);
      else await api.login(username, password, { twoFactorCode, newPassword });
      // A new login must not reuse federated sessions of another account.
      clearRemoteSessions();
      startHome(api);
    },

    resetPassword: async (serverUrl, token, newPassword) => {
      const url = normalizeServerUrl(serverUrl);
      const wellKnown = await fetchWellKnown(url);
      return new ApiClient(url, wellKnown.api_base_url, null, wellKnown.server_name).resetPassword(token, newPassword);
    },

    signOut: () => (signingOut ??= endSession().finally(() => (signingOut = null))),

    connectRemote: (server) => {
      const existing = get().clients[server];
      if (existing) return Promise.resolve(existing);
      if (server === useChat.getState().homeServer && get().api) return Promise.resolve(get().api!);
      let pending = connecting.get(server);
      if (!pending) {
        const gen = generation;
        pending = openRemote(server)
          .then(async (client) => {
            if (gen !== generation) {
              await client.discard();
              throw new SignedOutError();
            }
            start(client, false);
            return client;
          })
          .finally(() => {
            if (connecting.get(server) === pending) connecting.delete(server);
          });
        connecting.set(server, pending);
      }
      return pending;
    },
  };
});

/** The client of a specific server. Throws if not connected. */
export function useApiFor(server: string): ApiClient {
  const api = useSession((s) => s.clients[server] ?? (s.api?.serverName === server ? s.api : null));
  if (!api) throw new Error(`not connected to ${server}`);
  return api;
}

/** Fixes `useApi` to a server for a dialog that outlives the selection it was opened from. */
export const ApiServer = createContext<string | null>(null);

/**
 * The client of the server hosting the current selection (guild or DM) or
 * the one set by `ApiServer`, falling back to the home server. Only call
 * inside the logged-in app.
 */
export function useApi(): ApiClient {
  const fixed = useContext(ApiServer);
  const selected = useChat(selectedServer);
  const server = fixed ?? selected;
  const api = useSession((s) => (server && s.clients[server]) || s.api);
  if (!api) throw new Error("useApi used without a session");
  return api;
}

/** Store key of a guild/channel id on the home server. */
export function homeKey(id: string): string {
  return keyOf(useChat.getState().homeServer ?? "", id);
}

setClientLookup(() => {
  const { clients, api } = useSession.getState();
  return api ? { [api.serverName]: api, ...clients } : clients;
});
