// Keyboard formatting for the message composer: wraps the selection in
// markdown markers, or removes them if the selection is already wrapped.

export interface TextEdit {
  value: string;
  selectionStart: number;
  selectionEnd: number;
}

/** Shortcut (with Ctrl/Cmd) -> marker. */
export const SHORTCUTS: { key: string; shift: boolean; marker: string; label: string }[] = [
  { key: "b", shift: false, marker: "**", label: "bold" },
  { key: "i", shift: false, marker: "*", label: "italic" },
  { key: "u", shift: false, marker: "__", label: "underline" },
  { key: "x", shift: true, marker: "~~", label: "strike" },
  { key: "e", shift: false, marker: "`", label: "code" },
];

export function shortcutMarker(e: { key: string; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean; altKey: boolean }): string | null {
  if (!(e.ctrlKey || e.metaKey) || e.altKey) return null;
  const hit = SHORTCUTS.find((s) => s.key === e.key.toLowerCase() && s.shift === e.shiftKey);
  return hit?.marker ?? null;
}

/** Wraps (or unwraps) the selected text in `marker`. */
export function toggleMarker(edit: TextEdit, marker: string): TextEdit {
  const { value, selectionStart: start, selectionEnd: end } = edit;
  const m = marker.length;
  // Already wrapped around the selection: unwrap.
  if (value.slice(start - m, start) === marker && value.slice(end, end + m) === marker) {
    return {
      value: value.slice(0, start - m) + value.slice(start, end) + value.slice(end + m),
      selectionStart: start - m,
      selectionEnd: end - m,
    };
  }
  const selected = value.slice(start, end);
  // Selection includes the markers: unwrap.
  if (selected.length >= 2 * m && selected.startsWith(marker) && selected.endsWith(marker)) {
    const inner = selected.slice(m, -m);
    return {
      value: value.slice(0, start) + inner + value.slice(end),
      selectionStart: start,
      selectionEnd: start + inner.length,
    };
  }
  // Keep surrounding spaces outside the markers ("bold " -> "**bold** ").
  const lead = selected.length - selected.trimStart().length;
  const trail = selected.length - selected.trimEnd().length;
  const innerStart = start + lead;
  const innerEnd = Math.max(innerStart, end - trail);
  return {
    value: value.slice(0, innerStart) + marker + value.slice(innerStart, innerEnd) + marker + value.slice(innerEnd),
    selectionStart: innerStart + m,
    selectionEnd: innerEnd + m,
  };
}
