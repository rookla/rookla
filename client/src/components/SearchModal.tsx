import { useMemo, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import { hasPermission, Permission, type Message } from "../api/types";
import { resolveMessages } from "../e2ee/payload";
import { keyOf, useChat, type ChannelEntry } from "../store/chat";
import { useE2ee } from "../store/e2ee";
import { useGuildMembers } from "../store/hooks";
import { isLarge } from "../store/members";
import { filterMembers, MemberFilter, PICKER_MAX } from "./MemberFilter";
import { excerpt, highlightParts, matchesTerms, searchTerms, useJump } from "../store/search";
import { useApi } from "../store/session";
import { errorText, Modal } from "./common";
import { Icon } from "./icons";

const PAGE = 25;

interface Hit {
  message: Message;
  body: string;
  files: string[];
}

function Highlighted({ text, terms }: { text: string; terms: string[] }) {
  return (
    <>
      {highlightParts(text, terms).map((p, i) => (p.match ? <mark key={i}>{p.text}</mark> : <span key={i}>{p.text}</span>))}
    </>
  );
}

/**
 * Message search. Unencrypted guild channels are searched on the server;
 * encrypted channels and DMs only locally, in what this device has loaded
 * and decrypted, because the server can't read them.
 */
export function SearchModal({ channel, onClose }: { channel: ChannelEntry; onClose: () => void }) {
  const { t, i18n } = useTranslation();
  const api = useApi();
  const guildKey = channel.guild_id ? keyOf(channel.server, channel.guild_id) : null;
  const local = !!channel.encrypted || !guildKey;
  const members = useGuildMembers(guildKey ?? "");
  const channels = useChat((s) => (guildKey ? s.guilds[guildKey]?.channels : undefined));
  const guildPerms = useChat((s) => (guildKey ? s.guilds[guildKey]?.my_permissions : undefined));
  const dmOpen = useChat((s) => channel.key in s.dms);
  const history = useChat((s) => s.messages[channel.key]);
  const decrypted = useE2ee((s) => s.decrypted);
  const [query, setQuery] = useState("");
  const [scope, setScope] = useState<"guild" | "channel">("guild");
  const [author, setAuthor] = useState("");
  const [authorFilter, setAuthorFilter] = useState("");
  const [terms, setTerms] = useState<string[]>([]);
  const [hits, setHits] = useState<Hit[] | null>(null);
  const [more, setMore] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const fmt = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "medium", timeStyle: "short" });

  const sortedMembers = useMemo(
    () => {
      const list = filterMembers(members ?? [], authorFilter)
        .sort((a, b) => a.user.display_name.localeCompare(b.user.display_name))
        .slice(0, PICKER_MAX);
      // Keep the chosen author selectable while the filter changes.
      const chosen = members?.find((m) => m.user.id === author);
      return chosen && !list.includes(chosen) ? [chosen, ...list] : list;
    },
    [members, authorFilter, author],
  );

  function searchLocal(list: string[]) {
    const items = resolveMessages(history?.items ?? [], (id) => decrypted[keyOf(channel.server, id)]);
    const found: Hit[] = [];
    for (const d of items) {
      if (d.body === null) continue;
      const files = d.files?.map((f) => f.name) ?? d.message.attachments?.map((a) => a.filename) ?? [];
      if (matchesTerms([d.body, ...files], list)) found.push({ message: d.message, body: d.body, files });
    }
    setHits(found.reverse());
    setMore(false);
  }

  interface ServerQuery {
    q: string;
    list: string[];
    channelId?: string;
    authorId?: string;
  }
  const [last, setLast] = useState<ServerQuery | null>(null);

  async function searchServer(sq: ServerQuery, before?: string) {
    if (!channel.guild_id) return;
    setBusy(true);
    setError(null);
    try {
      const page = await api.searchMessages(channel.guild_id, {
        q: sq.q,
        channelId: sq.channelId,
        authorId: sq.authorId,
        before,
        limit: PAGE,
      });
      const found = page.map((m) => ({
        message: m,
        body: m.content,
        files: (m.attachments ?? []).map((a) => a.filename),
      }));
      setHits((h) => (before ? [...(h ?? []), ...found] : found));
      setMore(page.length === PAGE);
      setTerms(sq.list);
      setLast(sq);
    } catch (err) {
      setError(errorText(t, err));
    } finally {
      setBusy(false);
    }
  }

  function submit(e: FormEvent) {
    e.preventDefault();
    const list = searchTerms(query);
    if (!list.length && (local || !author)) return;
    setTerms(list);
    if (local) searchLocal(list);
    else
      void searchServer({
        q: query,
        list,
        channelId: scope === "channel" ? channel.id : undefined,
        authorId: author || undefined,
      });
  }

  function open(hit: Hit) {
    const key = keyOf(channel.server, hit.message.channel_id);
    useChat.getState().select(guildKey ?? "@me", key);
    useJump.getState().jump({ channelKey: key, messageId: hit.message.id });
    onClose();
  }

  const channelName = (id: string) => channels?.find((c) => c.id === id)?.name ?? "?";

  // Results stay on screen while permissions change: show only hits from
  // channels I can still see and read the history of.
  const readable = (channelId: string) => {
    if (!guildKey) return dmOpen;
    const c = channels?.find((x) => x.id === channelId);
    const perms = c?.my_permissions ?? guildPerms;
    return !!c && !!perms && hasPermission(perms, Permission.READ_HISTORY);
  };
  const shown = hits?.filter((hit) => readable(hit.message.channel_id)) ?? null;

  return (
    <Modal title={t("search.title")} onClose={onClose} wide>
      <div className="stack">
        <form className="search-form" onSubmit={submit} role="search">
          <input
            type="search"
            value={query}
            maxLength={200}
            placeholder={t("search.placeholder")}
            aria-label={t("search.placeholder")}
            onChange={(e) => setQuery(e.target.value)}
          />
          {!local && (
            <>
              <select value={scope} onChange={(e) => setScope(e.target.value as "guild" | "channel")} aria-label={t("search.scope")}>
                <option value="guild">{t("search.wholeGuild")}</option>
                <option value="channel">{t("search.thisChannel", { name: channel.name ?? "" })}</option>
              </select>
              {guildKey && isLarge(guildKey) && (
                <MemberFilter guildKey={guildKey} value={authorFilter} onChange={setAuthorFilter} />
              )}
              <select value={author} onChange={(e) => setAuthor(e.target.value)} aria-label={t("search.author")}>
                <option value="">{t("search.anyone")}</option>
                {sortedMembers.map((m) => (
                  <option key={m.user.id} value={m.user.id}>
                    {m.user.display_name}
                  </option>
                ))}
              </select>
            </>
          )}
          <button type="submit" disabled={busy}>
            {t("search.submit")}
          </button>
        </form>
        <p className="muted small">{local ? t("search.localHint") : t("search.serverHint")}</p>
        {error && <p className="error small">{error}</p>}
        {shown !== null && (
          <p className="muted small" aria-live="polite">
            {shown.length === 0 ? t("search.none") : t("search.count", { count: shown.length, more: more ? "+" : "" })}
          </p>
        )}
        {shown && shown.length > 0 && (
          <ul className="search-results">
            {shown.map((hit) => (
              <li key={hit.message.id}>
                <button type="button" className="search-hit" onClick={() => open(hit)}>
                  <span className="search-hit-meta">
                    <strong>{hit.message.author.display_name}</strong>
                    {!local && <span className="muted"> · #{channelName(hit.message.channel_id)}</span>}
                    <time className="muted" dateTime={hit.message.created_at}>
                      {" "}
                      · {fmt.format(new Date(hit.message.created_at))}
                    </time>
                  </span>
                  {hit.body && (
                    <span className="search-hit-text">
                      <Highlighted text={excerpt(hit.body, terms)} terms={terms} />
                    </span>
                  )}
                  {hit.files.length > 0 && (
                    <span className="search-hit-files muted small">
                      <Icon name="paperclip" size={14} /> <Highlighted text={hit.files.join(", ")} terms={terms} />
                    </span>
                  )}
                </button>
              </li>
            ))}
          </ul>
        )}
        {more && last && (
          <button
            type="button"
            className="secondary"
            disabled={busy}
            onClick={() => void searchServer(last, hits?.[hits.length - 1]?.message.id)}
          >
            {t("search.more")}
          </button>
        )}
      </div>
    </Modal>
  );
}
