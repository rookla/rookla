import { useEffect, useId, useRef, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";

import { ApiError } from "../api/client";
import type { User } from "../api/types";
import { useAvatarUrl } from "../store/files";
import { WornDecoration } from "./Decor";
import { Icon } from "./icons";

/** Translates an API error code, falling back to a generic message. */
export function errorText(t: TFunction, err: unknown): string {
  if (err instanceof ApiError) {
    if (err.code === "rate_limited") {
      return t("errors.rate_limited", { seconds: err.retryAfter ?? 1 });
    }
    return t(`errors.${err.code}`, { defaultValue: t("errors.unknown_error") });
  }
  // Errors from the WebAssembly module or the browser: show the details,
  // they are the only clue for debugging.
  if (err instanceof Error && err.message) return `${t("errors.unknown_error")} (${err.message})`;
  return t("errors.unknown_error");
}

/** Open modals, innermost last; only the innermost one reacts to Escape. */
const modalStack: object[] = [];

/** Elements that can take focus inside a container, in tab order. */
function focusables(root: HTMLElement): HTMLElement[] {
  return [
    ...root.querySelectorAll<HTMLElement>(
      'a[href], button:not([disabled]), input:not([disabled]):not([type="hidden"]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"]), video[controls], audio[controls]',
    ),
  ].filter((el) => !el.hidden && el.offsetParent !== null);
}

/**
 * Where focus goes when a modal closes: the element that had it or, if an
 * action in the modal removed that element, the first control in its nearest
 * surviving container, so keyboard users don't end up on the document body.
 */
function restoreFocus(previous: HTMLElement | null, ancestors: HTMLElement[]) {
  if (previous?.isConnected) {
    previous.focus();
    return;
  }
  for (const el of ancestors) {
    if (!el.isConnected) continue;
    const target = focusables(el)[0];
    if (target) {
      target.focus();
      return;
    }
  }
}

/** While a modal is open, the app behind it can't be reached. */
function setBackgroundInert(inert: boolean) {
  const root = document.getElementById("root");
  if (root) root.inert = inert;
}

export function Modal({
  title,
  onClose,
  children,
  wide,
  className,
}: {
  title: string;
  onClose: () => void;
  children: ReactNode;
  wide?: boolean;
  /** Extra class on the dialog, for modals with their own layout. */
  className?: string;
}) {
  const { t } = useTranslation();
  const ref = useRef<HTMLDivElement>(null);
  const titleId = useId();

  // Callers pass inline closures; keep the latest without re-running effects.
  const onCloseRef = useRef(onClose);
  useEffect(() => {
    onCloseRef.current = onClose;
  });

  useEffect(() => {
    const token = {};
    modalStack.push(token);
    setBackgroundInert(true);
    // Focus goes back where it was when the modal closes.
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const ancestors: HTMLElement[] = [];
    for (let el = previous?.parentElement; el && el !== document.body; el = el.parentElement) {
      ancestors.push(el);
    }
    const onKey = (e: KeyboardEvent) => {
      if (modalStack[modalStack.length - 1] !== token) return;
      if (e.key === "Escape") {
        onCloseRef.current();
      } else if (e.key === "Tab" && ref.current) {
        // Keep Tab inside the modal.
        const list = focusables(ref.current);
        if (!list.length) return;
        const first = list[0];
        const last = list[list.length - 1];
        const inside = ref.current.contains(document.activeElement);
        if (e.shiftKey && (document.activeElement === first || !inside)) {
          e.preventDefault();
          last?.focus();
        } else if (!e.shiftKey && (document.activeElement === last || !inside)) {
          e.preventDefault();
          first?.focus();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
      modalStack.splice(modalStack.indexOf(token), 1);
      if (!modalStack.length) setBackgroundInert(false);
      restoreFocus(previous, ancestors);
    };
  }, []);

  // Focus the first usable field once (not the close button in the header).
  // Hidden and disabled fields are skipped; if nothing took focus, the
  // dialog itself gets it.
  useEffect(() => {
    const root = ref.current;
    if (!root) return;
    const list = focusables(root);
    const target =
      list.find((el) => el.matches("input, textarea, select")) ??
      list.find((el) => el.matches(".stack button"));
    target?.focus();
    if (!target || document.activeElement !== target) root.focus();
  }, []);

  return createPortal(
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div
        className={["modal", wide && "wide", className].filter(Boolean).join(" ")}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
        ref={ref}
      >
        <header>
          <h2 id={titleId}>{title}</h2>
          <button type="button" className="icon-button" onClick={onClose} aria-label={t("common.close")}>
            <Icon name="close" />
          </button>
        </header>
        {children}
      </div>
    </div>,
    document.body,
  );
}

/**
 * Arrow keys, Home and End move between the tabs of a `role="tablist"`
 * and select the focused one.
 */
export function onTabListKey(e: ReactKeyboardEvent<HTMLElement>) {
  const tabs = [...e.currentTarget.querySelectorAll<HTMLElement>('[role="tab"]:not([disabled])')];
  const at = tabs.indexOf(document.activeElement as HTMLElement);
  const next =
    e.key === "ArrowRight" || e.key === "ArrowDown"
      ? at + 1
      : e.key === "ArrowLeft" || e.key === "ArrowUp"
        ? at - 1
        : e.key === "Home"
          ? 0
          : e.key === "End"
            ? tabs.length - 1
            : null;
  if (next === null || at === -1) return;
  e.preventDefault();
  const tab = tabs[(next + tabs.length) % tabs.length];
  tab?.focus();
  tab?.click();
}

/** First letters of up to two words, for guild and user avatars. */
export function initials(name: string): string {
  return (
    name
      .split(/\s+/)
      .filter(Boolean)
      .slice(0, 2)
      .map((w) => [...w][0]?.toUpperCase() ?? "")
      .join("") || "?"
  );
}

/** Below this size (pixels) a frame would only be a smudge. */
const FRAME_MIN_SIZE = 20;

interface AvatarProps {
  name: string;
  size?: number;
  /** Shows the user's avatar image and frame if they have them. */
  user?: Pick<User, "handle" | "avatar" | "frame">;
}

export function Avatar({ name, size = 36, user }: AvatarProps) {
  if (!user?.frame || size < FRAME_MIN_SIZE) return <PlainAvatar name={name} size={size} user={user} />;
  return (
    <span className="avatar-framed">
      <PlainAvatar name={name} size={size} user={user} />
      <WornDecoration handle={user.handle} hash={user.frame} className="avatar-frame" />
    </span>
  );
}

function PlainAvatar({ name, size, user }: AvatarProps & { size: number }) {
  const url = useAvatarUrl(user);
  if (url) {
    return (
      <img className="avatar avatar-image" src={url} alt="" aria-hidden="true" width={size} height={size} style={{ width: size, height: size }} />
    );
  }
  // Stable hue per name so avatars are distinguishable without images.
  let hash = 0;
  for (const ch of name) hash = (hash * 31 + ch.charCodeAt(0)) | 0;
  const hue = Math.abs(hash) % 360;
  return (
    <span
      className="avatar"
      aria-hidden="true"
      style={{ width: size, height: size, background: `hsl(${hue} 45% 45%)` }}
    >
      {initials(name)}
    </span>
  );
}
