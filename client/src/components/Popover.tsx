import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

/** Where a popover belongs: the clicked element's place on screen. */
export type Anchor = Pick<DOMRect, "left" | "top" | "right" | "bottom">;

const GAP = 8;

/**
 * Next to the anchor (right, else left, else wherever it fits), starting at
 * its top and always completely on screen if there is room.
 */
export function placePopover(
  anchor: Anchor,
  size: { width: number; height: number },
  view: { width: number; height: number },
): { left: number; top: number } {
  const right = anchor.right + GAP;
  const left = anchor.left - GAP - size.width;
  const x = right + size.width + GAP <= view.width ? right : left >= GAP ? left : view.width - size.width - GAP;
  const y = Math.min(anchor.top, view.height - size.height - GAP);
  return { left: Math.max(GAP, x), top: Math.max(GAP, y) };
}

/** Dialogs opened from the popover are outside of it but belong to it. */
const inDialog = (el: Element | null) => !!el?.closest(".modal-backdrop");

/**
 * A small dialog next to what was clicked. Unlike a modal it leaves the app
 * usable: Escape, a click elsewhere or tabbing out close it.
 */
export function Popover({
  label,
  anchor,
  onClose,
  children,
}: {
  label: string;
  anchor: Anchor;
  onClose: () => void;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ left: anchor.right + GAP, top: anchor.top });
  const close = useRef(onClose);
  useEffect(() => {
    close.current = onClose;
  });

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const place = () =>
      setPos(
        placePopover(
          anchor,
          { width: el.offsetWidth, height: el.offsetHeight },
          { width: window.innerWidth, height: window.innerHeight },
        ),
      );
    place();
    // The profile loads after opening and makes it taller.
    const observer = new ResizeObserver(place);
    observer.observe(el);
    return () => observer.disconnect();
  }, [anchor]);

  useEffect(() => {
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const el = ref.current;
    el?.focus();
    const outside = (target: EventTarget | null) =>
      target instanceof Element && !el?.contains(target) && !inDialog(target);
    const onDown = (e: MouseEvent) => outside(e.target) && close.current();
    const onFocus = (e: FocusEvent) => outside(e.target) && close.current();
    const onResize = () => close.current();
    document.addEventListener("mousedown", onDown);
    document.addEventListener("focusin", onFocus);
    window.addEventListener("resize", onResize);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("focusin", onFocus);
      window.removeEventListener("resize", onResize);
      // Back to what was clicked, unless something else has the focus by now.
      const active = document.activeElement;
      if (previous?.isConnected && (active === document.body || el?.contains(active))) {
        previous.focus({ preventScroll: true });
      }
    };
  }, []);

  return createPortal(
    <div
      ref={ref}
      className="popover"
      role="dialog"
      aria-label={label}
      tabIndex={-1}
      style={pos}
      onKeyDown={(e) => {
        // Keys pressed in a dialog opened from here arrive too (React tree).
        if (e.key !== "Escape" || !e.currentTarget.contains(e.target as Node)) return;
        e.preventDefault();
        e.stopPropagation();
        e.nativeEvent.stopImmediatePropagation();
        onClose();
      }}
    >
      {children}
    </div>,
    document.body,
  );
}
