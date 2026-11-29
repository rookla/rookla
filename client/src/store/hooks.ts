import { useEffect } from "react";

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
