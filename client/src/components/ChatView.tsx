import { useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import { useShallow } from "zustand/react/shallow";

import { hasPermission, Permission, type Message } from "../api/types";
import { useChat, type ChannelEntry } from "../store/chat";
import { useApi } from "../store/session";
import { Avatar, errorText } from "./common";
import { alertDialog, confirmDialog } from "./dialogs";
import { ReportModal } from "./moderation/ReportModal";
import { dmTitle } from "./Sidebar";

const PAGE_SIZE = 50;
/** Messages from the same author within this window are grouped. */
const GROUP_WINDOW_MS = 5 * 60 * 1000;

function useChannel(): { channel: ChannelEntry | null; perms: string | null } {
  const { guildId, channelId } = useChat((s) => s.selection);
  return useChat(
    useShallow((s) => {
      if (!channelId) return { channel: null, perms: null };
      if (guildId === "@me") return { channel: s.dms[channelId] ?? null, perms: null };
      const g = s.guilds[guildId];
      const channel = g?.channels.find((c) => c.key === channelId) ?? null;
      return {
        channel,
        perms: channel?.my_permissions ?? g?.my_permissions ?? null,
      };
    }),
  );
}

function MessageItem({
  message,
  server,
  grouped,
  canModerate,
}: {
  message: Message;
  /** Server hosting the channel. */
  server: string;
  grouped: boolean;
  canModerate: boolean;
}) {
  const { t, i18n } = useTranslation();
  const api = useApi();
  const me = useChat((s) => s.me);
  const [editing, setEditing] = useState(false);
  const [reporting, setReporting] = useState(false);
  const [draft, setDraft] = useState(message.content);
  const own = me?.handle === message.author.handle;
  const time = new Date(message.created_at);
  const fmt = new Intl.DateTimeFormat(i18n.resolvedLanguage, {
    dateStyle: "short",
    timeStyle: "short",
  });

  async function save() {
    const content = draft.trim();
    if (!content || content === message.content) return setEditing(false);
    try {
      useChat.getState().upsertMessage(await api.editMessage(message.channel_id, message.id, content), server);
      setEditing(false);
    } catch (err) {
      await alertDialog(t("common.error"), errorText(t, err));
    }
  }

  async function remove() {
    const ok = await confirmDialog({
      title: t("common.delete"),
      message: t("chat.confirmDelete"),
      confirmLabel: t("common.delete"),
      danger: true,
    });
    if (!ok) return;
    try {
      await api.deleteMessage(message.channel_id, message.id);
      useChat
        .getState()
        .apply({ t: "MESSAGE_DELETE", d: { id: message.id, channel_id: message.channel_id } }, server);
    } catch (err) {
      await alertDialog(t("common.error"), errorText(t, err));
    }
  }

  function onEditKey(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void save();
    } else if (e.key === "Escape") {
      setDraft(message.content);
      setEditing(false);
    }
  }

  return (
    <li className={`message ${grouped ? "grouped" : ""}`}>
      <div className="message-gutter">
        {!grouped && <Avatar name={message.author.display_name} />}
      </div>
      <div className="message-body">
        {!grouped && (
          <div className="message-meta">
            <span className="author" title={message.author.handle}>
              {message.author.display_name}
            </span>
            <time dateTime={message.created_at}>{fmt.format(time)}</time>
          </div>
        )}
        {editing ? (
          <div>
            <textarea
              className="edit-box"
              value={draft}
              maxLength={4000}
              autoFocus
              onChange={(e) => setDraft(e.target.value)}
              onKeyDown={onEditKey}
            />
            <div className="muted small">{t("chat.editHint")}</div>
          </div>
        ) : (
          <div className="content">
            {message.content}
            {message.edited_at && <span className="muted small"> {t("chat.edited")}</span>}
          </div>
        )}
      </div>
      {!editing && (
        <div className="message-actions">
          {own && (
            <button type="button" className="icon-button" onClick={() => setEditing(true)} title={t("common.edit")} aria-label={t("common.edit")}>
              ✎
            </button>
          )}
          {(own || canModerate) && (
            <button type="button" className="icon-button" onClick={() => void remove()} title={t("common.delete")} aria-label={t("common.delete")}>
              🗑
            </button>
          )}
          {!own && (
            <button type="button" className="icon-button" onClick={() => setReporting(true)} title={t("reports.action")} aria-label={t("reports.action")}>
              ⚑
            </button>
          )}
        </div>
      )}
      {reporting && <ReportModal message={message} onClose={() => setReporting(false)} />}
    </li>
  );
}

export function ChatView() {
  const { t } = useTranslation();
  const api = useApi();
  const me = useChat((s) => s.me);
  const { channel, perms } = useChannel();
  const history = useChat((s) => (channel ? s.messages[channel.key] : undefined));
  const [draft, setDraft] = useState("");
  const [sendError, setSendError] = useState<string | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const stickToBottom = useRef(true);
  const prevHeight = useRef(0);

  const isDm = channel?.kind === "dm";
  const canSend = isDm || (perms !== null && hasPermission(perms, Permission.SEND_MESSAGES));
  const canModerate = !isDm && perms !== null && hasPermission(perms, Permission.MANAGE_MESSAGES);
  const title = channel ? (isDm ? dmTitle(channel, me) : (channel.name ?? "")) : "";

  const loadOlder = useCallback(async () => {
    if (!channel) return;
    const state = useChat.getState();
    const current = state.messages[channel.key];
    if (current?.loading || current?.hasMore === false) return;
    state.setLoading(channel.key, true);
    prevHeight.current = listRef.current?.scrollHeight ?? 0;
    try {
      const before = current?.items[0]?.id;
      const page = await api.history(channel.id, before, PAGE_SIZE);
      useChat.getState().prependHistory(channel.key, page, page.length === PAGE_SIZE);
    } catch {
      useChat.getState().setLoading(channel.key, false);
    }
  }, [api, channel]);

  // Initial load when a channel is opened. The component is keyed by
  // channel id, so local state (draft, errors, scroll) resets per channel.
  useEffect(() => {
    if (channel && !useChat.getState().messages[channel.key]) void loadOlder();
  }, [channel, loadOlder]);

  // Keep the view pinned to the bottom for new messages, and keep the
  // position stable when older messages are prepended.
  useLayoutEffect(() => {
    const el = listRef.current;
    if (!el) return;
    if (stickToBottom.current) {
      el.scrollTop = el.scrollHeight;
    } else if (prevHeight.current) {
      el.scrollTop += el.scrollHeight - prevHeight.current;
      prevHeight.current = 0;
    }
  }, [history?.items]);

  function onScroll() {
    const el = listRef.current;
    if (!el) return;
    stickToBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
    if (el.scrollTop < 80 && history?.hasMore) void loadOlder();
  }

  async function send() {
    const content = draft.trim();
    if (!channel || !content) return;
    setDraft("");
    setSendError(null);
    stickToBottom.current = true;
    try {
      useChat
        .getState()
        .upsertMessage(await api.sendMessage(channel.id, content, crypto.randomUUID()), channel.server);
    } catch (err) {
      setDraft(content);
      setSendError(`${t("chat.sendFailed")} ${errorText(t, err)}`);
    }
  }

  function onKey(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void send();
    }
  }

  if (!channel) {
    return (
      <main className="chat empty">
        <p className="muted">{t("chat.noChannel")}</p>
      </main>
    );
  }

  const items = history?.items ?? [];
  return (
    <main className="chat">
      <header className="chat-header">
        <span className="hash" aria-hidden="true">
          {isDm ? "@" : "#"}
        </span>
        <h2>{title}</h2>
        {channel.topic && <span className="topic">{channel.topic}</span>}
      </header>
      <div className="messages" ref={listRef} onScroll={onScroll}>
        {history && !history.hasMore && (
          <p className="channel-start">
            {isDm ? t("chat.welcomeDm", { name: title }) : t("chat.welcome", { name: title })}
          </p>
        )}
        {history?.loading && <p className="muted center">{t("common.loading")}</p>}
        <ul>
          {items.map((m, i) => {
            const prev = items[i - 1];
            const grouped =
              !!prev &&
              prev.author.id === m.author.id &&
              new Date(m.created_at).getTime() - new Date(prev.created_at).getTime() < GROUP_WINDOW_MS;
            return <MessageItem key={m.id} message={m} server={channel.server} grouped={grouped} canModerate={canModerate} />;
          })}
        </ul>
      </div>
      <footer className="composer">
        {sendError && <p className="error small">{sendError}</p>}
        {canSend ? (
          <textarea
            value={draft}
            rows={1}
            maxLength={4000}
            placeholder={isDm ? t("chat.placeholderDm", { name: title }) : t("chat.placeholder", { name: title })}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={onKey}
          />
        ) : (
          <p className="muted">{t("chat.noPermission")}</p>
        )}
      </footer>
    </main>
  );
}
