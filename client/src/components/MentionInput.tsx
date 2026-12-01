import { useRef, useState, type KeyboardEvent, type TextareaHTMLAttributes } from "react";
import { useTranslation } from "react-i18next";

import type { Message } from "../api/types";
import {
  activeMention,
  matchCandidates,
  splitMentions,
  typedTarget,
  type MentionContext,
  type MentionTarget,
} from "../mentions";
import { Avatar } from "./common";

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
  ...rest
}: TextareaProps & {
  value: string;
  onValueChange: (value: string) => void;
  /** What can be mentioned here (without the user). */
  targets: MentionTarget[];
  /** Everyone mentionable, to pick unambiguous typed names. */
  context: MentionContext;
}) {
  const { t } = useTranslation();
  const ref = useRef<HTMLTextAreaElement>(null);
  const [mention, setMention] = useState<{ start: number; query: string } | null>(null);
  const [index, setIndex] = useState(0);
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
    if (open) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const step = e.key === "ArrowDown" ? 1 : -1;
        setIndex((i) => (i + step + suggestions.length) % suggestions.length);
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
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
                    <Avatar name={s.user.display_name} size={20} />
                    <span>{s.user.display_name}</span>
                    <span className="muted small">{s.user.handle}</span>
                  </>
                ) : s.kind === "role" ? (
                  <>
                    <span className="mention-icon" aria-hidden="true">
                      @
                    </span>
                    <span>{s.role.name}</span>
                    <span className="muted small">{t("chat.roleHint")}</span>
                  </>
                ) : (
                  <>
                    <span className="mention-icon" aria-hidden="true">
                      @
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
    </div>
  );
}

/**
 * Message text with mentions shown as names. `@everyone`/`@here` are only
 * highlighted if they took effect (`message` flags; encrypted messages
 * have none).
 */
export function MessageText({
  body,
  message,
  context,
  myId,
  myRoles,
}: {
  body: string;
  message: Message;
  context: MentionContext;
  myId: string | undefined;
  myRoles: string[] | undefined;
}) {
  const { t } = useTranslation();
  return (
    <>
      {splitMentions(body).map((part, i) => {
        if (typeof part === "string") return part;
        if ("user" in part) {
          const user = context.users.find((u) => u.id === part.user);
          return (
            <span key={i} className={`mention ${part.user === myId ? "me" : ""}`} title={user?.handle}>
              @{user?.display_name ?? t("chat.unknownUser")}
            </span>
          );
        }
        if ("role" in part) {
          const role = context.roles.find((r) => r.id === part.role);
          if (!role) return `<@&${part.role}>`;
          const mine = !!myRoles?.includes(role.id) && !!message.mention_roles?.includes(role.id);
          return (
            <span key={i} className={`mention ${mine ? "me" : ""}`}>
              @{role.name}
            </span>
          );
        }
        const word = "everyone" in part ? "@everyone" : "@here";
        const active = "everyone" in part ? message.mention_everyone : message.mention_here;
        return active ? (
          <span key={i} className="mention me">
            {word}
          </span>
        ) : (
          word
        );
      })}
    </>
  );
}
