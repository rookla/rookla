import { useEffect, useRef, type ReactNode } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";

import { ApiError } from "../api/client";
import type { User } from "../api/types";
import { useAvatarUrl } from "../store/files";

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

export function Modal({
  title,
  onClose,
  children,
  wide,
}: {
  title: string;
  onClose: () => void;
  children: ReactNode;
  wide?: boolean;
}) {
  const { t } = useTranslation();
  const ref = useRef<HTMLDivElement>(null);

  // Callers pass inline closures; keep the latest without re-running effects.
  const onCloseRef = useRef(onClose);
  useEffect(() => {
    onCloseRef.current = onClose;
  });

  useEffect(() => {
    const token = {};
    modalStack.push(token);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && modalStack[modalStack.length - 1] === token) onCloseRef.current();
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
      modalStack.splice(modalStack.indexOf(token), 1);
    };
  }, []);

  // Focus the first field once (not the close button in the header).
  useEffect(() => {
    const root = ref.current;
    const target =
      root?.querySelector<HTMLElement>("input, textarea") ??
      root?.querySelector<HTMLElement>(".stack button");
    target?.focus();
  }, []);

  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className={wide ? "modal wide" : "modal"} role="dialog" aria-modal="true" aria-label={title} ref={ref}>
        <header>
          <h2>{title}</h2>
          <button type="button" className="icon-button" onClick={onClose} aria-label={t("common.close")}>
            ×
          </button>
        </header>
        {children}
      </div>
    </div>
  );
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

export function Avatar({
  name,
  size = 36,
  user,
}: {
  name: string;
  size?: number;
  /** Shows the user's avatar image if they have one. */
  user?: Pick<User, "handle" | "avatar">;
}) {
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
