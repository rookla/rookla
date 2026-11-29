import { create } from "zustand";

import { ApiClient, loadSession } from "../api/client";
import { fetchWellKnown, normalizeServerUrl } from "../api/discovery";
import { Gateway, type GatewayStatus } from "../api/gateway";
import { useChat } from "./chat";

interface SessionState {
  api: ApiClient | null;
  gateway: Gateway | null;
  status: GatewayStatus;
  /** Restores a stored session on startup. */
  restore: () => void;
  /** Discovers the server and logs in or registers. */
  signIn: (opts: {
    serverUrl: string;
    username: string;
    password: string;
    displayName?: string;
    register: boolean;
  }) => Promise<void>;
  signOut: () => Promise<void>;
}

export const useSession = create<SessionState>((set, get) => {
  function start(api: ApiClient) {
    api.onSessionLost = () => {
      get().gateway?.stop();
      useChat.getState().reset();
      set({ api: null, gateway: null, status: "closed" });
    };
    const gateway = new Gateway(
      api,
      (event) => {
        const chat = useChat.getState();
        chat.apply(event);
        // My effective permissions may have changed: reload the guild.
        const guildId =
          event.t === "ROLE_UPDATE" || event.t === "ROLE_DELETE"
            ? event.d.guild_id
            : event.t === "MEMBER_UPDATE" && event.d.member.user.id === chat.me?.id
              ? event.d.guild_id
              : null;
        if (guildId) {
          api
            .getGuild(guildId)
            .then((g) => useChat.getState().upsertGuild(g))
            .catch(() => {});
        }
      },
      (status) => set({ status }),
    );
    set({ api, gateway });
    gateway.start();
  }

  return {
    api: null,
    gateway: null,
    status: "closed",

    restore: () => {
      if (get().api) return;
      const stored = loadSession();
      if (!stored) return;
      start(new ApiClient(stored.serverUrl, stored.apiBaseUrl, stored.refreshToken));
    },

    signIn: async ({ serverUrl, username, password, displayName, register }) => {
      const url = normalizeServerUrl(serverUrl);
      const wellKnown = await fetchWellKnown(url);
      const api = new ApiClient(url, wellKnown.api_base_url);
      if (register) await api.register(username, password, displayName);
      else await api.login(username, password);
      start(api);
    },

    signOut: async () => {
      const { api, gateway } = get();
      gateway?.stop();
      await api?.logout();
      useChat.getState().reset();
      set({ api: null, gateway: null, status: "closed" });
    },
  };
});

/** The API client; only call inside the authenticated part of the app. */
export function useApi(): ApiClient {
  const api = useSession((s) => s.api);
  if (!api) throw new Error("useApi used without a session");
  return api;
}
