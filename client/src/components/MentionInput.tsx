import { useRef, useState, type KeyboardEvent, type TextareaHTMLAttributes } from "react";
import { useTranslation } from "react-i18next";

import type { User } from "../api/types";
import { activeMention, matchCandidates, splitMentions, typedName } from "../mentions";
import { Avatar } from "./common";

type TextareaProps = Omit<TextareaHTMLAttributes<HTMLTextAreaElement>, "value" | "onChange">;

/**
 * A textarea that suggests people when typing `@`. Picking one inserts
 * their typed name (`@Name`); the caller converts with `toWire` on send.
 */
export function MentionTextarea({
  value,
  onValueChange,
  candidates,
  onKeyDown,
  className,
  ...rest
}: TextareaProps & {
  value: string;
  onValueChange: (value: string) => void;
  /** People who can be mentioned here (without the user). */
  candidates: User[];
}) {
  const { t } = useTranslation();
  const ref = useRef<HTMLTextAreaElement>(null);
  const [mention, setMention] = useState<{ start: number; query: string } | null>(null);
  const [index, setIndex] = useState(0);
  const suggestions = mention ? matchCandidates(mention.query, candidates) : [];
  const open = suggestions.length > 0;

  function track(text: string, caret: number) {
    const next = activeMention(text, caret);
    if (next?.query !== mention?.query || next?.start !== mention?.start) setIndex(0);
    setMention(next);
  }

  function pick(user: User) {
    const el = ref.current;
    if (!mention || !el) return;
    const caret = el.selectionStart;
    const insert = `${typedName(user, candidates)} `;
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
          {suggestions.map((u, i) => (
            <li key={u.id} role="option" aria-selected={i === index}>
              <button
                type="button"
                tabIndex={-1}
                // Keep focus (and the caret) in the textarea.
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => pick(u)}
              >
                <Avatar name={u.display_name} size={20} />
                <span>{u.display_name}</span>
                <span className="muted small">{u.handle}</span>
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

/** Message text with `<@id>` mentions shown as names. */
export function MessageText({ body, people, myId }: { body: string; people: User[]; myId: string | undefined }) {
  const { t } = useTranslation();
  return (
    <>
      {splitMentions(body).map((part, i) => {
        if (typeof part === "string") return part;
        const user = people.find((u) => u.id === part.id);
        return (
          <span key={i} className={`mention ${part.id === myId ? "me" : ""}`} title={user?.handle}>
            @{user?.display_name ?? t("chat.unknownUser")}
          </span>
        );
      })}
    </>
  );
}
