import { useTranslation } from "react-i18next";

import type { Member } from "../api/types";
import type { Key } from "../store/chat";
import { loadMoreMembers, useMemberPaging, useMemberSearch } from "../store/members";

/** Options shown in member pickers; narrow down with the search box. */
export const PICKER_MAX = 200;

/** Members whose display name or username starts with `query` (case-insensitive). */
export function filterMembers(list: Member[], query: string): Member[] {
  const q = query.trim().toLowerCase();
  if (!q) return list;
  return list.filter(
    (m) =>
      m.user.display_name.toLowerCase().startsWith(q) || m.user.handle.slice(1).toLowerCase().startsWith(q),
  );
}

/**
 * A search box for member pickers. In large guilds (not every member
 * loaded) typing searches the server and adds the results to the store.
 */
export function MemberFilter({
  guildKey,
  value,
  onChange,
}: {
  guildKey: Key;
  value: string;
  onChange: (value: string) => void;
}) {
  const { t } = useTranslation();
  const searching = useMemberSearch(guildKey, value);
  return (
    <input
      type="search"
      value={value}
      onChange={(e) => onChange(e.target.value)}
      placeholder={t("members.find")}
      aria-label={t("members.find")}
      aria-busy={searching}
    />
  );
}

/** "Load more" for member lists of large guilds; renders nothing otherwise. */
export function MoreMembers({ guildKey, loaded, total }: { guildKey: Key; loaded: number; total: number }) {
  const { t } = useTranslation();
  const paging = useMemberPaging((s) => s.paging[guildKey]);
  if (!paging || paging.complete || paging.end) return null;
  return (
    <button
      type="button"
      className="secondary"
      disabled={paging.loading}
      onClick={() => void loadMoreMembers(guildKey).catch(() => {})}
    >
      {paging.loading ? t("common.loading") : t("members.loadMore", { count: Math.max(0, total - loaded) })}
    </button>
  );
}
