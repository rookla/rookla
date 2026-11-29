import { useEffect, useState } from "react";

import { getAccount, type Account } from "../api/moderation";
import type { Member } from "../api/types";
import { serverOf, useChat, type Key } from "./chat";
import { useApi, useSession } from "./session";

/**
 * Members of a guild (by store key), loaded on first use from the guild's
 * server and kept fresh by that server's gateway.
 */
export function useGuildMembers(guildKey: Key): Member[] | undefined {
  const members = useChat((s) => s.members[guildKey]);
  const guildId = useChat((s) => s.guilds[guildKey]?.id);
  const api = useSession((s) => s.clients[serverOf(guildKey)]);

  useEffect(() => {
    if (!api || !guildId || useChat.getState().members[guildKey]) return;
    let cancelled = false;
    api
      .members(guildId)
      .then((list) => !cancelled && useChat.getState().setMembers(guildKey, list))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [api, guildId, guildKey]);

  return members;
}

/** Account facts at the server of the current selection (e.g. operator status). */
export function useAccount(): Account | null {
  const api = useApi();
  const [account, setAccount] = useState<{ api: unknown; value: Account } | null>(null);

  useEffect(() => {
    let cancelled = false;
    getAccount(api)
      .then((value) => !cancelled && setAccount({ api, value }))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [api]);

  // Ignore a result that belongs to a previously selected server.
  return account && account.api === api ? account.value : null;
}

/** My user record at the server hosting `key` (ids differ per server). */
export function useMyIdAt(key: Key): string | undefined {
  return useChat((s) => s.meByServer[serverOf(key)]?.id);
}
