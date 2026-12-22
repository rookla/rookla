import { useRef, useState, type KeyboardEvent, type ReactNode, type TextareaHTMLAttributes } from "react";
import { useTranslation } from "react-i18next";

import type { Message, User } from "../api/types";
import { shortcutMarker, toggleMarker } from "../formatting";
import type { Block } from "../markdown";
import {
  activeMention,
  matchCandidates,
  typedTarget,
  type MentionContext,
  type MentionTarget,
} from "../mentions";
import type { Key } from "../store/chat";
import { useMemberSearch } from "../store/members";
import { isComposing } from "./keys";
import { Avatar } from "./common";
import { Markdown, type MentionRenderer } from "./Markdown";
import { Icon } from "./icons";
import { useContextMenu } from "./Menu";
import { UserMenu } from "./UserMenu";

type TextareaProps = Omit<TextareaHTMLAttributes<HTMLTextAreaElement>, "value" | "onChange">;

const targetKey = (t: MentionTarget) =>
  t.kind === "user" ? `u${t.user.id}` : t.kind === "role" ? `r${t.role.id}` : t.kind;

/**
 * A textarea that suggests people, roles, `@everyone` and `@here` when
 * typing `@`. Picking one inserts its typed form (`@Name`); the caller
 * converts with `toWire` on send.
 */
export function MentionTextarea({
  value,
  onValueChange,
  targets,
  context,
  onKeyDown,
  className,
  trailing,
  guildKey,
  ...rest
}: TextareaProps & {
  value: string;
  onValueChange: (value: string) => void;
  /** What can be mentioned here (without the user). */
  targets: MentionTarget[];
  /** Everyone mentionable, to pick unambiguous typed names. */
  context: MentionContext;
  /** Rendered next to the textarea (e.g. a help button). */
  trailing?: ReactNode;
  /** Guild whose members are searched on the server while typing (large guilds). */
  guildKey?: Key | null;
}) {
  const { t } = useTranslation();
  const ref = useRef<HTMLTextAreaElement>(null);
  const [mention, setMention] = useState<{ start: number; query: string } | null>(null);
  const [index, setIndex] = useState(0);
  useMemberSearch(guildKey, mention?.query ?? "");
  const suggestions = mention ? matchCandidates(mention.query, targets) : [];
  const open = suggestions.length > 0;

  function track(text: string, caret: number) {
    const next = activeMention(text, caret);
    if (next?.query !== mention?.query || next?.start !== mention?.start) setIndex(0);
    setMention(next);
  }

  function pick(target: MentionTarget) {
    const el = ref.current;
    if (!mention || !el) return;
    const caret = el.selectionStart;
    const insert = `${typedTarget(target, context)} `;
    const next = value.slice(0, mention.start) + insert + value.slice(caret);
    onValueChange(next);
    setMention(null);
    const pos = mention.start + insert.length;
    requestAnimationFrame(() => {
      el.focus();
      el.setSelectionRange(pos, pos);
    });
  }

  function keyDown(e: KeyboardEvent<HTMLTextAreaElement>) {
    const marker = shortcutMarker(e);
    const el = ref.current;
    if (marker && el) {
      e.preventDefault();
      const next = toggleMarker(
        { value, selectionStart: el.selectionStart, selectionEnd: el.selectionEnd },
        marker,
      );
      onValueChange(next.value);
      requestAnimationFrame(() => el.setSelectionRange(next.selectionStart, next.selectionEnd));
      return;
    }
    if (open) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const step = e.key === "ArrowDown" ? 1 : -1;
        setIndex((i) => (i + step + suggestions.length) % suggestions.length);
        return;
      }
      if ((e.key === "Enter" && !isComposing(e)) || e.key === "Tab") {
        e.preventDefault();
        pick(suggestions[Math.min(index, suggestions.length - 1)]!);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setMention(null);
        return;
      }
    }
    onKeyDown?.(e);
  }

  return (
    <div className="composer-input">
      {open && (
        <ul className="mention-suggestions" role="listbox" aria-label={t("chat.mentionSuggestions")}>
          {suggestions.map((s, i) => (
            <li key={targetKey(s)} role="option" aria-selected={i === index}>
              <button
                type="button"
                tabIndex={-1}
                // Keep focus (and the caret) in the textarea.
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => pick(s)}
              >
                {s.kind === "user" ? (
                  <>
                    <Avatar name={s.user.display_name} user={s.user} size={20} />
                    <span>{s.user.display_name}</span>
                    <span className="muted small">{s.user.handle}</span>
                  </>
                ) : s.kind === "role" ? (
                  <>
                    <span className="mention-icon" aria-hidden="true">
                      <Icon name="at" size={16} />
                    </span>
                    <span>{s.role.name}</span>
                    <span className="muted small">{t("chat.roleHint")}</span>
                  </>
                ) : (
                  <>
                    <span className="mention-icon" aria-hidden="true">
                      <Icon name="at" size={16} />
                    </span>
                    <span>@{s.kind}</span>
                    <span className="muted small">{t(s.kind === "everyone" ? "chat.everyoneHint" : "chat.hereHint")}</span>
                  </>
                )}
              </button>
            </li>
          ))}
        </ul>
      )}
      <textarea
        {...rest}
        className={className}
        ref={ref}
        value={value}
        dir="auto"
        aria-autocomplete="list"
        aria-expanded={open}
        onChange={(e) => {
          onValueChange(e.target.value);
          track(e.target.value, e.target.selectionStart);
        }}
        onSelect={(e) => track(e.currentTarget.value, e.currentTarget.selectionStart)}
        onBlur={() => setMention(null)}
        onKeyDown={keyDown}
      />
      {trailing}
    </div>
  );
}

/**
 * Message text as markdown, with mentions shown as names. `@everyone` and
 * `@here` are only highlighted if they took effect (`message` flags;
 * encrypted messages have none).
 */
export function MessageText({
  blocks,
  message,
  context,
  myId,
  myRoles,
  guildKey,
}: {
  blocks: Block[];
  message: Message;
  context: MentionContext;
  myId: string | undefined;
  myRoles: string[] | undefined;
  /** The guild the message is in, for the mentioned people's menus. */
  guildKey?: string;
}) {
  const { t } = useTranslation();
  const mention: MentionRenderer = (node, key) => {
    if (node.t === "user") {
      const user = context.users.find((u) => u.id === node.id);
      if (user) return <UserMention key={key} user={user} me={node.id === myId} guildKey={guildKey} />;
      return (
        <span key={key} className="mention">
          @{t("chat.unknownUser")}
        </span>
      );
    }
    if (node.t === "role") {
      const role = context.roles.find((r) => r.id === node.id);
      if (!role) return `<@&${node.id}>`;
      const mine = !!myRoles?.includes(role.id) && !!message.mention_roles?.includes(role.id);
      return (
        <span key={key} className={`mention ${mine ? "me" : ""}`}>
          @{role.name}
        </span>
      );
    }
    const word = `@${node.t}`;
    const active = node.t === "everyone" ? message.mention_everyone : message.mention_here;
    return active ? (
      <span key={key} className="mention me">
        {word}
      </span>
    ) : (
      word
    );
  };
  return <Markdown blocks={blocks} mention={mention} />;
}

/** A mentioned person; right click opens their menu. */
function UserMention({ user, me, guildKey }: { user: User; me: boolean; guildKey?: string }) {
  const menu = useContextMenu();
  return (
    <span className={`mention ${me ? "me" : ""}`} title={user.handle} onContextMenu={menu.onContextMenu}>
      @{user.display_name}
      {menu.at && <UserMenu user={user} guildKey={guildKey} at={menu.at} onDone={menu.close} />}
    </span>
  );
}
