import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";

import { openExternal } from "../external";

// Also controls like sliders marked `data-menu-item`.
const ITEMS = '[role="menuitem"]:not([disabled]), [data-menu-item]:not([disabled])';

/**
 * A menu button with keyboard support: Enter/Space/ArrowDown open it and
 * focus the first item, arrows/Home/End move, Escape closes and returns to
 * the button, Tab or a click outside close it.
 */
export function useMenu() {
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);

  const items = () => [...(menu.current?.querySelectorAll<HTMLElement>(ITEMS) ?? [])];

  const close = useCallback((refocus = true) => {
    setOpen(false);
    if (refocus) trigger.current?.focus();
  }, []);

  useEffect(() => {
    if (!open) return;
    menu.current?.querySelector<HTMLElement>(ITEMS)?.focus();
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (!menu.current?.contains(target) && !trigger.current?.contains(target)) setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    return () => document.removeEventListener("mousedown", onDown);
  }, [open]);

  function onMenuKey(e: KeyboardEvent) {
    const list = items();
    const at = list.indexOf(document.activeElement as HTMLElement);
    const move = (i: number) => {
      e.preventDefault();
      list[(i + list.length) % list.length]?.focus();
    };
    if (e.key === "ArrowDown") move(at + 1);
    else if (e.key === "ArrowUp") move(at - 1);
    else if (e.key === "Home") move(0);
    else if (e.key === "End") move(list.length - 1);
    else if (e.key === "Escape") {
      // Don't also close a surrounding modal.
      e.preventDefault();
      e.stopPropagation();
      e.nativeEvent.stopImmediatePropagation();
      close();
    } else if (e.key === "Tab") setOpen(false);
  }

  function onTriggerKey(e: KeyboardEvent) {
    if (e.key === "ArrowDown" && !open) {
      e.preventDefault();
      setOpen(true);
    }
  }

  return {
    open,
    close,
    triggerProps: {
      ref: trigger,
      "aria-haspopup": "menu" as const,
      "aria-expanded": open,
      onClick: () => setOpen((o) => !o),
      onKeyDown: onTriggerKey,
      // A right click on the button opens the same menu.
      onContextMenu: (e: ReactMouseEvent) => {
        e.preventDefault();
        e.stopPropagation();
        setOpen(true);
      },
    },
    menuProps: { ref: menu, role: "menu", onKeyDown: onMenuKey },
  };
}

/** Where a context menu opens: the pointer, or the element for keyboard opens. */
export function contextMenuPoint(e: MouseEvent | ReactMouseEvent): { x: number; y: number } {
  // The context-menu key and Shift+F10 report no pointer position.
  if (e.clientX === 0 && e.clientY === 0 && e.currentTarget instanceof Element) {
    const r = e.currentTarget.getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
  }
  return { x: e.clientX, y: e.clientY };
}

/**
 * A menu at a screen position (right click). Same keys as `useMenu`;
 * closes on Escape, Tab, a click outside, scrolling or resizing, and then
 * returns focus to where it was.
 */
export function ContextMenu({
  x,
  y,
  label,
  onClose,
  children,
}: {
  x: number;
  y: number;
  label: string;
  onClose: () => void;
  children: ReactNode;
}) {
  const menu = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ left: x, top: y });
  const close = useRef(onClose);
  useEffect(() => {
    close.current = onClose;
  }, [onClose]);

  useLayoutEffect(() => {
    const el = menu.current;
    if (!el) return;
    // Keep it on screen.
    const r = el.getBoundingClientRect();
    setPos({
      left: Math.max(4, Math.min(x, window.innerWidth - r.width - 4)),
      top: Math.max(4, Math.min(y, window.innerHeight - r.height - 4)),
    });
  }, [x, y]);

  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    menu.current?.querySelector<HTMLElement>(ITEMS)?.focus();
    const dismiss = () => close.current();
    const onDown = (e: MouseEvent) => {
      if (!menu.current?.contains(e.target as Node)) dismiss();
    };
    document.addEventListener("mousedown", onDown);
    window.addEventListener("resize", dismiss);
    window.addEventListener("blur", dismiss);
    document.addEventListener("scroll", dismiss, true);
    return () => {
      document.removeEventListener("mousedown", onDown);
      window.removeEventListener("resize", dismiss);
      window.removeEventListener("blur", dismiss);
      document.removeEventListener("scroll", dismiss, true);
      if (previous && document.activeElement === document.body) previous.focus();
    };
  }, []);

  function onKey(e: KeyboardEvent) {
    const list = [...(menu.current?.querySelectorAll<HTMLElement>(ITEMS) ?? [])];
    const at = list.indexOf(document.activeElement as HTMLElement);
    const move = (i: number) => {
      e.preventDefault();
      list[(i + list.length) % list.length]?.focus();
    };
    if (e.key === "ArrowDown") move(at + 1);
    else if (e.key === "ArrowUp") move(at - 1);
    else if (e.key === "Home") move(0);
    else if (e.key === "End") move(list.length - 1);
    else if (e.key === "Escape" || e.key === "Tab") {
      e.preventDefault();
      e.stopPropagation();
      e.nativeEvent.stopImmediatePropagation();
      onClose();
    }
  }

  return createPortal(
    <div
      ref={menu}
      className="menu context-menu"
      role="menu"
      aria-label={label}
      style={{ left: pos.left, top: pos.top }}
      onKeyDown={onKey}
      onContextMenu={(e) => e.preventDefault()}
    >
      {children}
    </div>,
    document.body,
  );
}

// ------------------------------------------------------ right-click menus

export type Point = { x: number; y: number };

/**
 * Right-click state of one element: spread `onContextMenu` on it and render
 * the menu while `at` is set. Events from portals rendered inside the
 * element (its own menu or dialogs) are left alone.
 */
export function useContextMenu() {
  const [at, setAt] = useState<Point | null>(null);
  const onContextMenu = useCallback((e: ReactMouseEvent) => {
    if (!(e.currentTarget as Node).contains(e.target as Node)) return;
    e.preventDefault();
    e.stopPropagation();
    setAt(contextMenuPoint(e));
  }, []);
  const close = useCallback(() => setAt(null), []);
  return { at, onContextMenu, close };
}

type HostActions = {
  /** Closes the menu (the host stays until a dialog it opened closes). */
  close: () => void;
  /** Shows a dialog after the menu closed; `done` ends the host. */
  openDialog: (render: (done: () => void) => ReactNode) => void;
};

const HostContext = createContext<HostActions | null>(null);

/** The menu's actions, inside a `ContextMenuHost`. */
export function useMenuHost(): HostActions | null {
  return useContext(HostContext);
}

/**
 * A right-click menu whose items may open a dialog that outlives the menu.
 * Calls `onDone` once the menu and any dialog from it are closed.
 */
export function ContextMenuHost({
  at,
  label,
  onDone,
  children,
}: {
  at: Point;
  label: string;
  onDone: () => void;
  children: ReactNode;
}) {
  const [menuOpen, setMenuOpen] = useState(true);
  const [dialog, setDialog] = useState<((done: () => void) => ReactNode) | null>(null);
  const actions = useMemo<HostActions>(
    () => ({
      close: () => setMenuOpen(false),
      openDialog: (render) => setDialog(() => render),
    }),
    [],
  );
  return (
    <HostContext.Provider value={actions}>
      {menuOpen && (
        <ContextMenu x={at.x} y={at.y} label={label} onClose={onDone}>
          {children}
        </ContextMenu>
      )}
      {dialog?.(onDone)}
      {!menuOpen && !dialog && <DoneWhenIdle onDone={onDone} />}
    </HostContext.Provider>
  );
}

/** Ends the host once the chosen action needs no dialog. */
function DoneWhenIdle({ onDone }: { onDone: () => void }) {
  useEffect(() => onDone(), [onDone]);
  return null;
}

/** One entry of a `ContextMenuHost`: closes the menu, then runs `onSelect`. */
export function MenuItem({
  onSelect,
  danger,
  disabled,
  children,
}: {
  onSelect: () => void;
  danger?: boolean;
  disabled?: boolean;
  children: ReactNode;
}) {
  const host = useMenuHost();
  return (
    <button
      type="button"
      role="menuitem"
      className={danger ? "danger" : undefined}
      disabled={disabled}
      onClick={() => {
        host?.close();
        onSelect();
      }}
    >
      {children}
    </button>
  );
}

export function copyText(text: string): void {
  void navigator.clipboard?.writeText(text).catch(() => {});
}

/** What was right-clicked besides the app's own elements: a link, selected text. */
export type NativeTarget = { link: HTMLAnchorElement | null; selection: string };

export function nativeTarget(target: EventTarget | null): NativeTarget {
  const el = target instanceof Element ? target : null;
  const anchor = el?.closest<HTMLAnchorElement>("a[href]") ?? null;
  const link = anchor && /^https?:/i.test(anchor.href) ? anchor : null;
  const sel = window.getSelection();
  let selection = "";
  if (sel && !sel.isCollapsed && sel.rangeCount && el && sel.getRangeAt(0).intersectsNode(el)) {
    selection = sel.toString();
  }
  return { link, selection };
}

/** Copy (selected text), open and copy link, for any context menu. */
export function NativeItems({ target, separator }: { target: NativeTarget; separator?: boolean }) {
  const { t } = useTranslation();
  const { link, selection } = target;
  if (!link && !selection) return null;
  return (
    <>
      {selection && <MenuItem onSelect={() => copyText(selection)}>{t("common.copy")}</MenuItem>}
      {link && (
        <MenuItem
          onSelect={() => {
            // Through the link itself, so masked links still ask first.
            if (link.isConnected) link.click();
            else openExternal(link.href);
          }}
        >
          {t("contextMenu.openLink")}
        </MenuItem>
      )}
      {link && <MenuItem onSelect={() => copyText(link.href)}>{t("contextMenu.copyLink")}</MenuItem>}
      {separator && <hr />}
    </>
  );
}

/** Text fields keep the browser's menu (paste, spelling suggestions). */
function isTextField(el: Element | null): boolean {
  const field = el?.closest("input, textarea, [contenteditable]");
  if (!field) return false;
  if (field instanceof HTMLInputElement) {
    return ["text", "search", "email", "password", "url", "tel", "number"].includes(field.type);
  }
  return field instanceof HTMLTextAreaElement || (field as HTMLElement).isContentEditable;
}

/**
 * The browser's context menu never shows outside text fields: right clicks
 * the app doesn't handle get a menu for links and selected text, or none.
 */
export function GlobalContextMenu() {
  const { t } = useTranslation();
  const [menu, setMenu] = useState<(Point & { target: NativeTarget }) | null>(null);
  useEffect(() => {
    const onMenu = (e: MouseEvent) => {
      if (e.defaultPrevented || isTextField(e.target instanceof Element ? e.target : null)) return;
      e.preventDefault();
      const target = nativeTarget(e.target);
      setMenu(target.link || target.selection ? { x: e.clientX, y: e.clientY, target } : null);
    };
    document.addEventListener("contextmenu", onMenu);
    return () => document.removeEventListener("contextmenu", onMenu);
  }, []);
  if (!menu) return null;
  return (
    <ContextMenuHost key={`${menu.x},${menu.y}`} at={menu} label={t("contextMenu.label")} onDone={() => setMenu(null)}>
      <NativeItems target={menu.target} />
    </ContextMenuHost>
  );
}
