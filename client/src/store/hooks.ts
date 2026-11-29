import { useEffect, useState } from "react";

import { getAccount, type Account } from "../api/moderation";

import type { Member } from "../api/types";
import { useChat } from "./chat";
import { useApi } from "./session";

/** Members of a guild, loaded on first use and kept fresh by the gateway. */
export function useGuildMembers(guildId: string): Member[] | undefined {
  const api = useApi();
  const members = useChat((s) => s.members[guildId]);

  useEffect(() => {
    if (useChat.getState().members[guildId]) return;
    let cancelled = false;
    api
      .members(guildId)
      .then((list) => !cancelled && useChat.getState().setMembers(guildId, list))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [api, guildId]);

  return members;
}

/** Account facts of the current server (e.g. operator status). */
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
