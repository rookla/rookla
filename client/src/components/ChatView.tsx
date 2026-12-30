import {
  Fragment,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type MouseEvent as ReactMouseEvent,
} from "react";
import { Trans, useTranslation } from "react-i18next";
import { useShallow } from "zustand/react/shallow";

import { ApiError } from "../api/client";
import { enableEncryption } from "../api/e2ee";
import { hasPermission, Permission, type Message } from "../api/types";
import { resolveMessages, type DisplayMessage } from "../e2ee/payload";
import { encryptedMentionsMe, fromWire, mentionsMe, toWire, type MentionContext, type MentionTarget } from "../mentions";
import { welcomeParts, welcomeText } from "../welcome";
import { channelPrefs, keyOf, useChat, type ChannelEntry } from "../store/chat";
import { useGuildMembers } from "../store/hooks";
import { useEnsureMembers } from "../store/members";
import {
  encryptedEditsOf,
  findChannel,
  openEncryptedChannel,
  restoreHistory,
  sendEncrypted,
  useChangedContacts,
  useE2ee,
} from "../store/e2ee";
import { attemptFor, composerSession, forgetAttempt, patchComposer, useComposer, type PendingFile } from "../store/composer";
import { useIsBlocked } from "../store/privacy";
import { useApi } from "../store/session";
import { BackButton } from "./BackButton";
import { MembersButton } from "./MembersButton";
import { Avatar, errorText } from "./common";
import { alertDialog, confirmDialog } from "./dialogs";
import { ChannelEncryptionModal } from "./e2ee/ChannelEncryptionModal";
import { RecoveryKeyModal } from "./e2ee/EncryptionSettings";
import { ReportModal } from "./moderation/ReportModal";
import { mentionedIds, parseMarkdown, previewLinks } from "../markdown";
import { usePreviewsEnabled } from "../store/previews";
import { uploadAttachment } from "../api/files";
import { encryptFile } from "../e2ee/files";
import type { FileRef } from "../e2ee/payload";
import { inspectImage } from "../media";
import { cleanFileBytes } from "../metadata";
import { memberColor } from "../roles";
import { resetTyping, sendTyping, useTypists } from "../store/typing";
import { useJump } from "../store/search";
import { formatSize, refreshUploadLimits, useUploadLimits } from "../store/files";
import { isComposing } from "./keys";
import { ExpirySelect, MessageAttachments, PendingFiles } from "./Attachments";
import { FormattingHelp } from "./FormattingHelp";
import { LinkPreviews } from "./Markdown";
import { MentionTextarea, MessageText } from "./MentionInput";
import { NotificationSettingsModal } from "./NotificationSettings";
import type { Anchor } from "./Popover";
import { SearchModal } from "./SearchModal";
import { dmTitle } from "./Sidebar";
import { CallButton, DmCall } from "./voice/Voice";
import { toggleBlock, UserCard } from "./UserCard";
import { Icon } from "./icons";
import { ContextMenuHost, copyText, MenuItem, NativeItems, nativeTarget, useContextMenu, type NativeTarget, type Point } from "./Menu";
import { UserMenu } from "./UserMenu";

const PAGE_SIZE = 50;
/** Jumping to a message loads up to this many (larger) pages before it. */
const JUMP_PAGES = 100;
const JUMP_PAGE_SIZE = 100;
/** Files per message (server limit). */
const FILES_PER_MESSAGE = 10;

/** A DM or guild channel by store key. */
function findChannelByKey(key: string): ChannelEntry | undefined {
  const i = key.lastIndexOf("|");
  return findChannel(key.slice(0, i), key.slice(i + 1));
}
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

/** "Alice is typing…" below the message list. */
function TypingIndicator({ channelKey, myId }: { channelKey: string; myId: string | undefined }) {
  const { t } = useTranslation();
  const typists = useTypists(channelKey, myId);
  const names = typists.map((u) => u.display_name);
  const text =
    names.length === 0
      ? ""
      : names.length === 1
        ? t("chat.typing.one", { name: names[0] })
        : names.length === 2
          ? t("chat.typing.two", { a: names[0], b: names[1] })
          : t("chat.typing.many");
  return (
    <p className="typing muted small" aria-live="polite">
      {text}
    </p>
  );
}

/** Reads new messages from others to screen readers. */
function NewMessageAnnouncer({ items, myId }: { items: DisplayMessage[]; myId: string | undefined }) {
  const { t } = useTranslation();
  const last = items[items.length - 1];
  const blocked = useIsBlocked(last?.message.author.handle);
  // The newest message seen so far, updated during render (no effect needed).
  const [seen, setSeen] = useState<string | null>(last?.message.id ?? null);
  const [text, setText] = useState("");
  // Encrypted messages count once decrypted.
  if (last && last.message.id !== seen && (last.body !== null || last.problem !== "pending")) {
    setSeen(last.message.id);
    // Not on open, not for my own messages, not for older pages.
    const newer = seen !== null && BigInt(last.message.id) > BigInt(seen);
    if (newer && last.message.author.id !== myId && last.body !== null && !blocked) {
      setText(
        last.message.kind === "member_join"
          ? last.message.content
            ? welcomeText(last.message.content, last.message.author.display_name)
            : t("chat.memberJoinText", { name: last.message.author.display_name })
          : t("a11y.newMessage", { name: last.message.author.display_name, text: last.body.slice(0, 300) }),
      );
    }
  }
  return (
    <div className="visually-hidden" aria-live="polite">
      {text}
    </div>
  );
}

/** A notice the server posted: a member joined. */
function SystemMessageItem({
  message,
  channel,
  canModerate,
  myId,
}: {
  message: Message;
  channel: ChannelEntry;
  canModerate: boolean;
  myId: string | undefined;
}) {
  const { t, i18n } = useTranslation();
  const api = useApi();
  const [card, setCard] = useState<Anchor | null>(null);
  const authorMenu = useContextMenu();
  const guildKey = channel.guild_id ? keyOf(channel.server, channel.guild_id) : undefined;
  const fmt = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "short", timeStyle: "short" });
  const own = message.author.id === myId;
  const nameProps = {
    type: "button" as const,
    className: "author",
    title: message.author.handle,
    onClick: (e: ReactMouseEvent) => setCard(e.currentTarget.getBoundingClientRect()),
    onContextMenu: authorMenu.onContextMenu,
  };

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
        .apply({ t: "MESSAGE_DELETE", d: { id: message.id, channel_id: message.channel_id } }, channel.server);
    } catch (err) {
      await alertDialog(t("common.error"), errorText(t, err));
    }
  }

  return (
    <li id={`msg-${message.id}`} className="message system-message">
      <div className="message-gutter">
        <Icon name="memberJoin" size={18} />
      </div>
      <div className="message-body">
        <span>
          {message.content ? (
            // The community's own welcome message, with the member in place of {user}.
            welcomeParts(message.content).map((part, i) => (
              <Fragment key={i}>
                {i > 0 && <button {...nameProps}>{message.author.display_name}</button>}
                {part}
              </Fragment>
            ))
          ) : (
            <Trans
              i18nKey="chat.memberJoin"
              values={{ name: message.author.display_name }}
              components={{ name: <button {...nameProps} /> }}
            />
          )}
        </span>
        <time dateTime={message.created_at}>{fmt.format(new Date(message.created_at))}</time>
      </div>
      {(own || canModerate) && (
        <div className="message-actions">
          <button type="button" className="icon-button" onClick={() => void remove()} title={t("common.delete")} aria-label={t("common.delete")}>
            <Icon name="trash" size={16} />
          </button>
        </div>
      )}
      {card && <UserCard user={message.author} anchor={card} onClose={() => setCard(null)} />}
      {authorMenu.at && (
        <UserMenu user={message.author} guildKey={guildKey} at={authorMenu.at} onDone={authorMenu.close} />
      )}
    </li>
  );
}

function MessageItem({
  display,
  channel,
  grouped,
  canModerate,
  context,
  myId,
  myRoles,
  highlighted,
}: {
  display: DisplayMessage;
  /** The channel the message belongs to. */
  channel: ChannelEntry;
  grouped: boolean;
  canModerate: boolean;
  /** Who can be mentioned in this channel (incl. the user). */
  context: MentionContext;
  /** My user id at the channel's server. */
  myId: string | undefined;
  /** My roles in the channel's guild. */
  myRoles: string[] | undefined;
  /** Shown after jumping to it, e.g. from search. */
  highlighted?: boolean;
}) {
  const { t, i18n } = useTranslation();
  const api = useApi();
  const me = useChat((s) => s.me);
  const message = display.message;
  const server = channel.server;
  const encrypted = !!message.encrypted;
  const [editing, setEditing] = useState(false);
  const [reporting, setReporting] = useState(false);
  const [card, setCard] = useState<Anchor | null>(null);
  const [reveal, setReveal] = useState(false);
  const authorMenu = useContextMenu();
  const [menu, setMenu] = useState<(Point & { target: NativeTarget }) | null>(null);
  const guildKey = channel.guild_id ? keyOf(server, channel.guild_id) : undefined;
  const [draft, setDraft] = useState("");
  const own = me?.handle === message.author.handle;
  const authorColor = useChat((s) => {
    if (!channel.guild_id) return undefined;
    const key = keyOf(server, channel.guild_id);
    const member = s.members[key]?.find((m) => m.user.id === message.author.id);
    return memberColor(member?.roles, s.guilds[key]?.roles ?? []);
  });
  const hidden = useIsBlocked(message.author.handle) && !reveal;
  const blocks = useMemo(() => parseMarkdown(display.body ?? ""), [display.body]);
  const previewUrls = useMemo(() => previewLinks(blocks), [blocks]);
  const previewsOn = usePreviewsEnabled(encrypted || !!channel.encrypted);
  const mentioned = encrypted
    ? encryptedMentionsMe(display.body ?? "", myId, myRoles, context.roles)
    : mentionsMe(message, myId, myRoles, false) || !!message.mention_here;
  const time = new Date(message.created_at);
  const fmt = new Intl.DateTimeFormat(i18n.resolvedLanguage, {
    dateStyle: "short",
    timeStyle: "short",
  });

  function startEdit() {
    setDraft(fromWire(display.body ?? "", context));
    setEditing(true);
  }

  async function save() {
    const content = toWire(draft.trim(), context);
    if (!content || content === display.body) return setEditing(false);
    try {
      if (encrypted) {
        // An edit is a new encrypted message referring to the original.
        const sent = await sendEncrypted(channel, { v: 1, type: "edit", target: message.id, body: content });
        useChat.getState().upsertMessage(sent, server);
      } else {
        useChat.getState().upsertMessage(await api.editMessage(message.channel_id, message.id, content), server);
      }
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
      // Edits of an encrypted message are messages of their own: they go too.
      if (encrypted) {
        for (const id of await encryptedEditsOf(channel, message.id)) {
          await api.deleteMessage(message.channel_id, id).catch(() => {});
        }
      }
      await api.deleteMessage(message.channel_id, message.id);
      useChat
        .getState()
        .apply({ t: "MESSAGE_DELETE", d: { id: message.id, channel_id: message.channel_id } }, server);
    } catch (err) {
      await alertDialog(t("common.error"), errorText(t, err));
    }
  }

  function onEditKey(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (e.key === "Enter" && !e.shiftKey && !isComposing(e)) {
      e.preventDefault();
      void save();
    } else if (e.key === "Escape") {
      setEditing(false);
    }
  }

  const problem =
    display.problem === "pending"
      ? t("e2ee.decrypting")
      : display.problem === "before_join"
        ? t("e2ee.beforeJoin")
      : display.problem === "not_in_backup"
        ? t("e2ee.notInBackup")
      : display.problem === "sender_mismatch"
        ? t("e2ee.senderMismatch")
      : display.problem === "franking_mismatch"
        ? t("e2ee.frankingMismatch")
        : display.problem
          ? t("e2ee.undecryptable")
          : null;

  return (
    <li
      id={`msg-${message.id}`}
      tabIndex={highlighted ? -1 : undefined}
      className={`message ${grouped ? "grouped" : ""} ${
        !own && !hidden && mentioned ? "mentioned" : ""
      } ${highlighted ? "jump-highlight" : ""}`}
      onContextMenu={(e) => {
        // Not for portals rendered inside (menus, dialogs) or while editing.
        if (editing || !e.currentTarget.contains(e.target as Node)) return;
        e.preventDefault();
        setMenu({ x: e.clientX, y: e.clientY, target: nativeTarget(e.target) });
      }}
    >
      <div className="message-gutter" onContextMenu={grouped ? undefined : authorMenu.onContextMenu}>
        {!grouped && <Avatar name={message.author.display_name} user={message.author} />}
      </div>
      <div className="message-body">
        {!grouped && (
          <div className="message-meta">
            <button
              type="button"
              className="author"
              title={message.author.handle}
              style={{ color: authorColor }}
              onClick={(e) => setCard(e.currentTarget.getBoundingClientRect())}
              onContextMenu={authorMenu.onContextMenu}
            >
              {message.author.display_name}
            </button>
            <time dateTime={message.created_at}>{fmt.format(time)}</time>
          </div>
        )}
        {editing ? (
          <div>
            <MentionTextarea
              className="edit-box"
              value={draft}
              maxLength={4000}
              autoFocus
              onValueChange={setDraft}
              targets={context.users
                .filter((u) => u.id !== myId)
                .map((user): MentionTarget => ({ kind: "user", user }))}
              context={context}
              guildKey={channel.guild_id ? keyOf(server, channel.guild_id) : null}
              onKeyDown={onEditKey}
            />
            <div className="muted small">{t("chat.editHint")}</div>
          </div>
        ) : hidden ? (
          <div className="content muted blocked-message">
            {t("privacy.blockedMessage")}
            <button type="button" className="link-button" onClick={() => setReveal(true)}>
              {t("privacy.show")}
            </button>
          </div>
        ) : problem ? (
          <div className={`content muted ${display.problem === "sender_mismatch" || display.problem === "franking_mismatch" ? "error" : ""}`}>
            <Icon name="lock" size={14} />{" "}
            {problem}
          </div>
        ) : (
          <div className="content">
            {display.plaintext === "after" && (
              <div className="error small">
                <Icon name="unlock" size={14} /> {t("e2ee.unexpectedPlaintext")}
              </div>
            )}
            <MessageText blocks={blocks} message={message} context={context} myId={myId} myRoles={myRoles} guildKey={guildKey} />
            {display.plaintext === "before" && channel.encrypted && (
              <span className="muted small edited-mark" title={t("e2ee.plaintextHint")}>
                {t("e2ee.notEncrypted")}
              </span>
            )}
            {display.edited && <span className="muted small edited-mark">{t("chat.edited")}</span>}
            {previewsOn && <LinkPreviews urls={previewUrls} />}
            <MessageAttachments api={api} message={message} files={display.files} />
          </div>
        )}
      </div>
      {!editing && (
        <div className="message-actions">
          {own && display.body !== null && (
            <button type="button" className="icon-button" onClick={startEdit} title={t("common.edit")} aria-label={t("common.edit")}>
              <Icon name="edit" size={16} />
            </button>
          )}
          {(own || canModerate) && (
            <button type="button" className="icon-button" onClick={() => void remove()} title={t("common.delete")} aria-label={t("common.delete")}>
              <Icon name="trash" size={16} />
            </button>
          )}
          {!own && display.body !== null && (
            <button type="button" className="icon-button" onClick={() => setReporting(true)} title={t("reports.action")} aria-label={t("reports.action")}>
              <Icon name="flag" size={16} />
            </button>
          )}
        </div>
      )}
      {card && <UserCard user={message.author} anchor={card} onClose={() => setCard(null)} />}
      {authorMenu.at && (
        <UserMenu user={message.author} guildKey={guildKey} at={authorMenu.at} onDone={authorMenu.close} />
      )}
      {menu && (
        <ContextMenuHost at={menu} label={t("contextMenu.message")} onDone={() => setMenu(null)}>
          <NativeItems target={menu.target} separator />
          {display.body !== null && !hidden && (
            <MenuItem onSelect={() => copyText(fromWire(display.body ?? "", context))}>{t("contextMenu.copyText")}</MenuItem>
          )}
          {own && display.body !== null && <MenuItem onSelect={startEdit}>{t("common.edit")}</MenuItem>}
          {!own && display.body !== null && (
            <MenuItem onSelect={() => setReporting(true)}>{t("reports.action")}</MenuItem>
          )}
          {(own || canModerate) && (
            <>
              <hr />
              <MenuItem danger onSelect={() => void remove()}>
                {t("common.delete")}
              </MenuItem>
            </>
          )}
        </ContextMenuHost>
      )}
      {reporting && (
        <ReportModal
          message={message}
          content={display.body ?? ""}
          encrypted={encrypted}
          franking={display.franking}
          onClose={() => setReporting(false)}
        />
      )}
    </li>
  );
}

export function ChatView() {
  const { t } = useTranslation();
  const api = useApi();
  const me = useChat((s) => s.me);
  const { channel, perms } = useChannel();
  const history = useChat((s) => (channel ? s.messages[channel.key] : undefined));
  const composerKey = channel?.key ?? "";
  const { draft, files: pending, expiresIn, sending, error: sendError } = useComposer(channel?.key);
  const setSendError = (error: string | null) => patchComposer(composerKey, { error });
  const setPending = (change: (files: PendingFile[]) => PendingFile[]) =>
    patchComposer(composerKey, (c) => ({ files: change(c.files) }));
  const [panel, setPanel] = useState<"devices" | "recovery" | "notifications" | "formatting" | "search" | null>(null);
  const [dragging, setDragging] = useState(false);
  const fileInput = useRef<HTMLInputElement>(null);
  const [limitsVersion, setLimitsVersion] = useState(0);
  const limits = useUploadLimits(api, limitsVersion);
  const channelMuted = useChat((s) => (channel ? channelPrefs(s, channel.key).muted : false));
  const listRef = useRef<HTMLDivElement>(null);
  const stickToBottom = useRef(true);
  const prevHeight = useRef(0);

  const isDm = channel?.kind === "dm";
  const canSend = isDm || (perms !== null && hasPermission(perms, Permission.SEND_MESSAGES));
  const canModerate = !isDm && perms !== null && hasPermission(perms, Permission.MANAGE_MESSAGES);
  const canAttach = isDm || (perms !== null && hasPermission(perms, Permission.ATTACH_FILES));
  const canManageChannel = !isDm && perms !== null && hasPermission(perms, Permission.MANAGE_CHANNELS);
  const title = channel ? (isDm ? dmTitle(channel, me) : (channel.name ?? "")) : "";
  // The other participant of a DM (DMs have exactly two).
  const peer = isDm ? channel?.recipients?.find((u) => u.handle !== me?.handle) : undefined;
  const peerBlocked = useIsBlocked(peer?.handle);
  const encrypted = !!channel?.encrypted;
  const e2eeStatus = useE2ee((s) => s.status);
  const e2eeError = useE2ee((s) => s.error);
  const channelStatus = useE2ee((s) => (channel ? s.channels[channel.key] : undefined));
  const decrypted = useE2ee((s) => s.decrypted);
  const backupLocked = useE2ee((s) => !!s.backup.info && !s.backup.hasKey);
  const hasBackupKey = useE2ee((s) => s.backup.hasKey);
  const backupSearched = useE2ee((s) => !!channel && hasBackupKey && !!s.backupSearched[channel.key]);
  const e2eeReady = e2eeStatus === "ready" && channelStatus?.status === "ready";
  const changed = useChangedContacts(encrypted ? channel?.key : undefined, me?.handle);
  const guildKey = channel?.guild_id ? keyOf(channel.server, channel.guild_id) : null;
  const guildMembers = useGuildMembers(guildKey ?? "");
  // Large guilds: load the members behind authors and mentions on screen.
  const shownPeople = useMemo(() => {
    if (!guildKey || !channel) return [];
    const ids = new Set<string>();
    for (const m of history?.items ?? []) {
      ids.add(m.author.id);
      const payload = decrypted[keyOf(channel.server, m.id)]?.payload;
      const body = payload?.type === "text" ? payload.body : m.content;
      if (body.includes("<@")) for (const id of mentionedIds(body).users) ids.add(id);
    }
    return [...ids].sort();
  }, [guildKey, channel, history?.items, decrypted]);
  useEnsureMembers(guildKey, shownPeople);
  const myId = useChat((s) => (channel ? s.meByServer[channel.server]?.id : undefined));
  const guild = useChat((s) => (channel?.guild_id ? s.guilds[keyOf(channel.server, channel.guild_id)] : undefined));
  const people = useMemo(
    () => (channel?.guild_id ? (guildMembers ?? []).map((m) => m.user) : (channel?.recipients ?? [])),
    [channel?.guild_id, channel?.recipients, guildMembers],
  );
  const myRoles = guild?.my_roles;
  const context = useMemo<MentionContext>(
    () => ({ users: people, roles: (guild?.roles ?? []).filter((r) => r.id !== guild?.id) }),
    [people, guild?.roles, guild?.id],
  );
  // @everyone/@here and non-mentionable roles need MENTION_EVERYONE; the
  // server can't check mentions in encrypted channels, so there only people
  // and mentionable roles are offered.
  const canMentionAll =
    !!guild && !channel?.encrypted && perms !== null && hasPermission(perms, Permission.MENTION_EVERYONE);
  const targets = useMemo<MentionTarget[]>(
    () => [
      ...people.filter((u) => u.id !== myId).map((user): MentionTarget => ({ kind: "user", user })),
      ...context.roles
        .filter((role) => role.mentionable || canMentionAll)
        .map((role): MentionTarget => ({ kind: "role", role })),
      ...(canMentionAll ? ([{ kind: "everyone" }, { kind: "here" }] as MentionTarget[]) : []),
    ],
    [people, myId, context.roles, canMentionAll],
  );
  // Where "new messages" start: the read position when the channel opened.
  const [readMarker] = useState(() => (channel ? useChat.getState().readStates[channel.key]?.lastReadId : null));
  const nameOf = (handle: string) => people.find((u) => u.handle === handle)?.display_name ?? handle;

  // Without READ_HISTORY only messages arriving while the channel is open show.
  const canReadOld = !channel?.guild_id || perms === null || hasPermission(perms, Permission.READ_HISTORY);
  const loadOlder = useCallback(async (size = PAGE_SIZE) => {
    if (!channel) return;
    const state = useChat.getState();
    const current = state.messages[channel.key];
    if (current?.loading || current?.hasMore === false) return;
    if (!canReadOld) {
      state.setLoading(channel.key, false);
      state.prependHistory(channel.key, [], false);
      return;
    }
    // A page requested before a reconnect is dropped when it arrives after.
    const generation = state.generations[channel.server] ?? 0;
    // An answer for an entry dropped meanwhile (READ_HISTORY taken away) is dropped too.
    const request = state.setLoading(channel.key, true);
    prevHeight.current = listRef.current?.scrollHeight ?? 0;
    try {
      const before = current?.items[0]?.id;
      const page = await api.history(channel.id, before, size);
      useChat.getState().prependHistory(channel.key, page, page.length === size, generation, request);
    } catch {
      useChat.getState().historyFailed(channel.key, generation, request);
    }
  }, [api, channel, canReadOld]);

  // Initial load when a channel is opened (again after a failed load). The
  // component is keyed by channel id, so local state (scroll, panels) resets
  // per channel; what is being written stays in the composer store.
  useEffect(() => {
    const entry = channel && useChat.getState().messages[channel.key];
    if (channel && (!entry || entry.failed)) void loadOlder();
  }, [channel, loadOlder]);

  // Jump to a message (from search): load older pages until it's there.
  const jumpTarget = useJump((s) => s.target);
  const [highlight, setHighlight] = useState<string | null>(null);
  useEffect(() => {
    if (!channel || !jumpTarget || jumpTarget.channelKey !== channel.key) return;
    const target = jumpTarget.messageId;
    let cancelled = false;
    void (async () => {
      const loaded = () => useChat.getState().messages[channel.key];
      const found = () => !!loaded()?.items.some((m) => m.id === target);
      for (let page = 0; page < JUMP_PAGES && !cancelled && !found(); page++) {
        while (loaded()?.loading && !cancelled) await new Promise((r) => setTimeout(r, 100));
        const oldest = loaded()?.items[0]?.id;
        // Older than the target already: it was deleted.
        if (cancelled || found() || loaded()?.hasMore === false || (oldest && BigInt(oldest) < BigInt(target))) break;
        await loadOlder(JUMP_PAGE_SIZE);
        if (loaded()?.failed) break;
      }
      if (cancelled) return;
      useJump.getState().jump(null);
      if (!found()) {
        void alertDialog(t("search.title"), t("search.jumpFailed"));
        return;
      }
      stickToBottom.current = false;
      setHighlight(target);
    })();
    return () => {
      cancelled = true;
    };
  }, [channel, jumpTarget, loadOlder, t]);
  useEffect(() => {
    if (!highlight) return;
    const el = document.getElementById(`msg-${highlight}`);
    el?.scrollIntoView({ block: "center" });
    el?.focus({ preventScroll: true });
    const timer = setTimeout(() => setHighlight(null), 3000);
    return () => clearTimeout(timer);
  }, [highlight]);

  // Encrypted DMs: join the MLS group and catch up once E2EE is running.
  const channelKey = channel?.key;
  useEffect(() => {
    const c = channelKey ? findChannelByKey(channelKey) : undefined;
    if (c?.encrypted && e2eeStatus === "ready") void openEncryptedChannel(c);
  }, [channelKey, encrypted, e2eeStatus]);

  // Older encrypted messages this device never saw come from the backup.
  useEffect(() => {
    if (channel?.encrypted && e2eeStatus === "ready" && history?.items.length) {
      restoreHistory(channel, history.items);
    }
  }, [channel, e2eeStatus, history?.items, hasBackupKey]);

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

  function addFiles(list: FileList | File[]) {
    const files = [...list];
    if (!files.length) return;
    setSendError(null);
    if (!canAttach) return setSendError(t("files.noPermission"));
    const max = limits?.max_bytes;
    const tooBig = files.find((f) => max !== undefined && f.size > max);
    const quota = limits?.quota_bytes;
    const adding = [...pending.map((p) => p.file), ...files].reduce((sum, f) => sum + f.size, 0);
    if (quota != null && (limits?.used_bytes ?? 0) + adding > quota) {
      return setSendError(t("files.quotaExceeded", { size: formatSize(quota) }));
    }
    if (tooBig) {
      return setSendError(t("files.tooLarge", { name: tooBig.name, size: formatSize(max!) }));
    }
    setPending((p) => {
      const next = [...p, ...files.map((file) => ({ key: crypto.randomUUID(), file, progress: null }))];
      if (next.length > FILES_PER_MESSAGE) setSendError(t("files.tooMany", { count: FILES_PER_MESSAGE }));
      return next.slice(0, FILES_PER_MESSAGE);
    });
  }

  async function send() {
    const typed = draft.trim();
    if (!channel || (!typed && !pending.length) || sending) return;
    const content = toWire(typed, context);
    const files = pending;
    // Sending the same again after a lost answer must not send it twice.
    const { nonce, uploads } = attemptFor(channel.key, content, files, expiresIn);
    // After a sign-out the composer belongs to the next session.
    const signedOut = composerSession();
    patchComposer(channel.key, { error: null, sending: true });
    stickToBottom.current = true;
    const progress = (key: string, value: number) => {
      if (!signedOut()) setPending((p) => p.map((f) => (f.key === key ? { ...f, progress: value } : f)));
    };
    try {
      // Upload first; the message refers to the uploaded files.
      const ids: string[] = [];
      const refs: FileRef[] = [];
      for (const f of files) {
        const done = uploads.get(f.key);
        if (done) {
          ids.push(...done.ids);
          if (done.ref) refs.push(done.ref);
          continue;
        }
        progress(f.key, 0);
        if (channel.encrypted) {
          // Location and camera details must not leave with the photo.
          const plain = await cleanFileBytes(f.file);
          const enc = await encryptFile(plain);
          const uploaded = await uploadAttachment(api, channel.id, enc.ciphertext, {
            // The real name stays inside the encrypted message.
            filename: "file",
            encrypted: true,
            expiresIn: expiresIn ?? undefined,
            onProgress: (v) => progress(f.key, v),
          });
          const own = [uploaded.id];
          const ref: FileRef = { id: uploaded.id, name: f.file.name, type: f.file.type, size: plain.byteLength, key: enc.key, iv: enc.iv };
          // The server can't make previews of ciphertext: send our own.
          const image = await inspectImage(f.file);
          if (image) {
            ref.w = image.w;
            ref.h = image.h;
            if (image.thumb) {
              const encThumb = await encryptFile(await image.thumb.arrayBuffer(), enc.key);
              const thumb = await uploadAttachment(api, channel.id, encThumb.ciphertext, {
                filename: "file",
                encrypted: true,
                expiresIn: expiresIn ?? undefined,
              });
              own.push(thumb.id);
              ref.thumb = { id: thumb.id, iv: encThumb.iv, size: image.thumb.size };
            }
          }
          ids.push(...own);
          refs.push(ref);
          uploads.set(f.key, { ids: own, ref });
        } else {
          const uploaded = await uploadAttachment(api, channel.id, f.file, {
            filename: f.file.name,
            encrypted: false,
            contentType: f.file.type,
            expiresIn: expiresIn ?? undefined,
            onProgress: (v) => progress(f.key, v),
          });
          ids.push(uploaded.id);
          uploads.set(f.key, { ids: [uploaded.id] });
        }
      }
      const sent = channel.encrypted
        ? await sendEncrypted(
            channel,
            refs.length ? { v: 1, type: "text", body: content, files: refs } : { v: 1, type: "text", body: content },
            ids,
            nonce,
          )
        : await api.sendMessage(channel.id, content, nonce, ids);
      if (signedOut()) return;
      forgetAttempt(channel.key);
      useChat.getState().upsertMessage(sent, channel.server);
      resetTyping(api, channel.id);
      patchComposer(channel.key, { draft: "", files: [], expiresIn: null });
      if (files.length) {
        refreshUploadLimits(api.serverName);
        setLimitsVersion((v) => v + 1);
      }
    } catch (err) {
      if (signedOut()) return;
      // Refused for sure: start over (an upload may be gone, for example).
      if (err instanceof ApiError && err.status >= 400 && err.status < 500) forgetAttempt(channel.key);
      setPending((p) => p.map((f) => ({ ...f, progress: null })));
      setSendError(`${t("chat.sendFailed")} ${errorText(t, err)}`);
    } finally {
      if (!signedOut()) patchComposer(channel.key, { sending: false });
    }
  }

  async function encrypt() {
    if (!channel) return;
    const ok = await confirmDialog({
      title: t("e2ee.enableTitle"),
      message: t(isDm ? "e2ee.enableConfirm" : "e2ee.enableConfirmChannel"),
      confirmLabel: t("e2ee.enable"),
    });
    if (!ok) return;
    try {
      const updated = await enableEncryption(api, channel.id);
      useChat.getState().apply({ t: "CHANNEL_UPDATE", d: updated }, channel.server);
    } catch (err) {
      await alertDialog(t("common.error"), errorText(t, err));
    }
  }

  function onKey(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (e.key === "Enter" && !e.shiftKey && !isComposing(e)) {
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

  // Messages from before this device joined can't be decrypted by MLS;
  // only the key backup has them.
  const joinedAt = channelStatus?.joinedAt;
  const beforeJoin = backupSearched ? "not_in_backup" : "before_join";
  const items = resolveMessages(history?.items ?? [], (id) => decrypted[keyOf(channel.server, id)]).map((d) =>
    d.problem === "pending" && joinedAt && BigInt(d.message.id) < BigInt(joinedAt) ? { ...d, problem: beforeJoin } : d,
  );
  const composerBlocked = peerBlocked
    ? t("privacy.youBlocked")
    : !encrypted
    ? null
    : e2eeStatus === "locked"
      ? t("e2ee.lockedTab")
      : e2eeStatus === "unsupported"
      ? t("e2ee.unsupported")
      : e2eeStatus === "error"
        ? t(e2eeError === "storage_unavailable" ? "e2ee.noStorage" : "e2ee.unavailable")
        : channelStatus?.status === "error"
          ? t("e2ee.channelFailed")
          : !e2eeReady
            ? t("e2ee.settingUp")
            : null;
  return (
    <main
      className={`chat ${dragging ? "dragging" : ""}`}
      onDragOver={(e) => {
        if (!canSend || composerBlocked || !e.dataTransfer.types.includes("Files")) return;
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={(e) => {
        if (e.currentTarget === e.target) setDragging(false);
      }}
      onDrop={(e) => {
        if (!e.dataTransfer.files.length) return;
        e.preventDefault();
        setDragging(false);
        if (!sending) addFiles(e.dataTransfer.files);
      }}
    >
      <header className="chat-header">
        <BackButton />
        <span className="hash" aria-hidden="true">
          <Icon name={isDm ? "at" : "hash"} />
        </span>
        <h2>{title}</h2>
        {channel.topic && <span className="topic">{channel.topic}</span>}
        {encrypted && (
          <button
            type="button"
            className="e2ee-badge"
            title={t("e2ee.encryptedHint")}
            onClick={() => setPanel("devices")}
          >
            <Icon name={changed.length ? "warning" : "lock"} size={14} /> {t("e2ee.encrypted")}
          </button>
        )}
        {!encrypted && (isDm || canManageChannel) && channel.kind === (isDm ? "dm" : "text") && (
          <button type="button" className="e2ee-badge off" title={t("e2ee.notEncryptedHint")} onClick={() => void encrypt()}>
            <Icon name="unlock" size={14} /> {t("e2ee.notEncrypted")}
          </button>
        )}
        {isDm && <CallButton channel={channel} />}
        <button
          type="button"
          className="icon-button header-search"
          title={t("search.title")}
          aria-label={t("search.title")}
          onClick={() => setPanel("search")}
        >
          <Icon name="search" />
        </button>
        <button
          type="button"
          className="icon-button header-bell"
          title={t("notifications.settings")}
          aria-label={t("notifications.settings")}
          onClick={() => setPanel("notifications")}
        >
          <Icon name={channelMuted ? "bellOff" : "bell"} />
        </button>
        {!isDm && <MembersButton />}
        {peer && (
          <button
            type="button"
            className="secondary small"
            onClick={() =>
              void toggleBlock(t, peer, peerBlocked).catch((err) => alertDialog(t("common.error"), errorText(t, err)))
            }
          >
            {peerBlocked ? t("privacy.unblock") : t("privacy.block")}
          </button>
        )}
      </header>
      {isDm && <DmCall channel={channel} />}
      {encrypted && backupLocked && (
        <div className="banner">
          <span>{t("e2ee.backupLockedBanner")}</span>
          <button type="button" className="secondary small" onClick={() => setPanel("recovery")}>
            {t("e2ee.enterRecoveryKey")}
          </button>
        </div>
      )}
      {panel === "devices" && <ChannelEncryptionModal channel={channel} onClose={() => setPanel(null)} />}
      {panel === "recovery" && <RecoveryKeyModal onClose={() => setPanel(null)} />}
      {panel === "formatting" && <FormattingHelp onClose={() => setPanel(null)} />}
      {panel === "search" && <SearchModal channel={channel} onClose={() => setPanel(null)} />}
      {panel === "notifications" && (
        <NotificationSettingsModal targetKey={channel.key} onClose={() => setPanel(null)} />
      )}
      <div
        className="messages"
        ref={listRef}
        onScroll={onScroll}
        role="region"
        aria-label={t("a11y.messages", { name: title })}
        tabIndex={0}
      >
        {history && !history.hasMore && canReadOld && (
          <p className="channel-start">
            {isDm ? t("chat.welcomeDm", { name: title }) : t("chat.welcome", { name: title })}
          </p>
        )}
        {!canReadOld && <p className="muted center">{t("chat.noHistoryPermission")}</p>}
        {history?.loading && <p className="muted center">{t("common.loading")}</p>}
        {history?.failed && !history.loading && (
          <p className="muted center">
            {t("chat.historyFailed")}{" "}
            <button type="button" className="link-button" onClick={() => void loadOlder()}>
              {t("chat.retry")}
            </button>
          </p>
        )}
        <ul>
          {items.map((d, i) => {
            const m = d.message;
            const prev = items[i - 1]?.message;
            const grouped =
              !!prev &&
              (m.kind ?? "default") === "default" &&
              (prev.kind ?? "default") === "default" &&
              prev.author.id === m.author.id &&
              new Date(m.created_at).getTime() - new Date(prev.created_at).getTime() < GROUP_WINDOW_MS;
            const firstNew =
              !!readMarker &&
              m.author.id !== myId &&
              BigInt(m.id) > BigInt(readMarker) &&
              (!prev || BigInt(prev.id) <= BigInt(readMarker));
            return (
              <Fragment key={m.id}>
                {firstNew && (
                  <li className="new-messages-divider" role="separator">
                    {t("unread.newMessages")}
                  </li>
                )}
                {m.kind === "member_join" ? (
                  <SystemMessageItem message={m} channel={channel} canModerate={canModerate} myId={myId} />
                ) : (
                <MessageItem
                  display={d}
                  channel={channel}
                  grouped={grouped && !firstNew}
                  canModerate={canModerate}
                  context={context}
                  myId={myId}
                  myRoles={myRoles}
                  highlighted={highlight === m.id}
                />
                )}
              </Fragment>
            );
          })}
        </ul>
      </div>
      <footer className="composer" id="composer">
        {changed.length > 0 && (
          <p className="verify-warning small">
            <Icon name="warning" size={14} />{" "}
            {t("verify.changedWarning", { names: changed.map(nameOf).join(", "), count: changed.length })}
            <button type="button" className="link-button" onClick={() => setPanel("devices")}>
              {t("verify.review")}
            </button>
          </p>
        )}
        <TypingIndicator channelKey={channel.key} myId={myId} />
        <NewMessageAnnouncer items={items} myId={myId} />
        {sendError && <p className="error small">{sendError}</p>}
        {pending.length > 0 && (
          <div className="composer-files">
            <PendingFiles files={pending} disabled={sending} onRemove={(key) => setPending((p) => p.filter((f) => f.key !== key))} />
            <ExpirySelect value={expiresIn} onChange={(value) => patchComposer(channel.key, { expiresIn: value })} maxAge={limits?.max_age_secs ?? null} />
          </div>
        )}
        {composerBlocked ? (
          <p className="muted">{composerBlocked}</p>
        ) : canSend ? (
          <MentionTextarea
            value={draft}
            rows={1}
            maxLength={4000}
            placeholder={isDm ? t("chat.placeholderDm", { name: title }) : t("chat.placeholder", { name: title })}
            onValueChange={(value) => {
              patchComposer(channel.key, { draft: value });
              if (value.trim()) sendTyping(api, channel.id);
            }}
            targets={targets}
            context={context}
            guildKey={guildKey}
            // Read-only, not disabled: a disabled field drops focus, and the
            // next message would need a click first.
            readOnly={sending}
            aria-busy={sending}
            onPaste={(e) => {
              if (e.clipboardData.files.length) {
                e.preventDefault();
                // The send in progress clears the pending files when it's done.
                if (!sending) addFiles(e.clipboardData.files);
              }
            }}
            trailing={
              <>
                {canAttach && (
                  <>
                    <button
                      type="button"
                      className="icon-button composer-attach"
                      title={t("files.attach")}
                      aria-label={t("files.attach")}
                      disabled={sending}
                      onClick={() => fileInput.current?.click()}
                    >
                      <Icon name="paperclip" />
                    </button>
                    <input
                      ref={fileInput}
                      type="file"
                      multiple
                      hidden
                      onChange={(e) => {
                        if (e.target.files) addFiles(e.target.files);
                        e.target.value = "";
                      }}
                    />
                  </>
                )}
                <button
                  type="button"
                  className="icon-button composer-help"
                  title={t("formatting.title")}
                  aria-label={t("formatting.title")}
                  onClick={() => setPanel("formatting")}
                >
                  <Icon name="formatting" />
                </button>
              </>
            }
            onKeyDown={onKey}
          />
        ) : (
          <p className="muted">{t("chat.noPermission")}</p>
        )}
      </footer>
    </main>
  );
}
