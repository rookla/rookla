// Colour themes. A theme sets the CSS colour variables of the page; the
// built-in "light" and "dark" use the values from styles.css. Users can
// create their own (based on any theme), and import or export them as
// small JSON files. Settings are per device (browser profile).
//
// Themes only carry colours, checked against a strict pattern, never CSS:
// a shared theme file must not be able to load anything or restyle the UI
// to mislead.

import { create } from "zustand";

export type Scheme = "light" | "dark";

/** Variables a theme may set, in the order the editor shows them. */
export const THEME_VARS = [
  "bg",
  "surface",
  "surface-2",
  "rail",
  "text",
  "muted",
  "accent",
  "accent-text",
  "accent-fg",
  "border",
  "ok",
  "warn",
  "error",
] as const;
export type ThemeVar = (typeof THEME_VARS)[number];

export interface Theme {
  id: string;
  name: string;
  /** Light or dark base: native controls, code colours, defaults. */
  base: Scheme;
  colors: Partial<Record<ThemeVar, string>>;
}

/** The colours of the plain light and dark themes (as in styles.css). */
export const BASE_COLORS: Record<Scheme, Record<ThemeVar, string>> = {
  light: {
    bg: "#fbf8f1",
    surface: "#f5f1e7",
    "surface-2": "#ece6d9",
    rail: "#e4ddcd",
    text: "#1e1e2a",
    muted: "#5d5a66",
    accent: "#ffc53d",
    "accent-text": "#1e1e2a",
    "accent-fg": "#7a4f00",
    border: "#ddd5c4",
    ok: "#2f8a3f",
    warn: "#b35300",
    error: "#c62828",
  },
  dark: {
    bg: "#1e1e28",
    surface: "#191922",
    "surface-2": "#262632",
    rail: "#121218",
    text: "#f0ede5",
    muted: "#a6a2ae",
    accent: "#ffc53d",
    "accent-text": "#1e1e2a",
    "accent-fg": "#ffc53d",
    border: "#2e2e3c",
    ok: "#6cc77a",
    warn: "#ff9f43",
    error: "#ef6b6b",
  },
};

const LIGHT: Theme = { id: "light", name: "Light", base: "light", colors: {} };
const DARK: Theme = { id: "dark", name: "Dark", base: "dark", colors: {} };

export const BUILTIN_THEMES: Theme[] = [
  LIGHT,
  DARK,
  {
    id: "midnight",
    name: "Midnight",
    base: "dark",
    colors: {
      bg: "#0d1117",
      surface: "#111620",
      "surface-2": "#0a0e14",
      rail: "#06080c",
      text: "#dce3ee",
      muted: "#8b96a8",
      accent: "#4d9fff",
      "accent-text": "#04111f",
      border: "#1f2733",
    },
  },
  {
    id: "forest",
    name: "Forest",
    base: "dark",
    colors: {
      bg: "#1f2a24",
      surface: "#1a231e",
      "surface-2": "#151d18",
      rail: "#111712",
      text: "#e3ece5",
      muted: "#9aaea0",
      accent: "#5fbf7f",
      "accent-text": "#0c1a10",
      border: "#2c3a31",
    },
  },
  {
    id: "paper",
    name: "Paper",
    base: "light",
    colors: {
      bg: "#f4efe6",
      surface: "#fbf8f2",
      "surface-2": "#ece5d8",
      rail: "#e4dccc",
      text: "#2d2a24",
      muted: "#6e675a",
      accent: "#a5542a",
      "accent-text": "#ffffff",
      border: "#d8cfbe",
    },
  },
  {
    id: "rose",
    name: "Rose",
    base: "light",
    colors: {
      bg: "#fbf1f4",
      surface: "#ffffff",
      "surface-2": "#f6e4ea",
      rail: "#f0d8e0",
      text: "#2e1f25",
      muted: "#7a5f69",
      accent: "#c2416b",
      "accent-text": "#ffffff",
      border: "#ebd0da",
    },
  },
  {
    id: "contrast",
    name: "High contrast",
    base: "dark",
    colors: {
      bg: "#000000",
      surface: "#000000",
      "surface-2": "#111111",
      rail: "#000000",
      text: "#ffffff",
      muted: "#d0d0d0",
      accent: "#ffd400",
      "accent-text": "#000000",
      border: "#ffffff",
      ok: "#4dff88",
      warn: "#ffd400",
      error: "#ff6b6b",
    },
  },
];

/** `system` follows the operating system's light or dark mode. */
export type ThemeChoice = "system" | string;

export const MAX_CUSTOM_THEMES = 30;
export const THEME_NAME_MAX = 40;
const STORE_KEY = "rookla.theme";
/** Marks exported theme files (and their format version). */
const FILE_TAG = "rookla_theme";

/** `#rgb`, `#rrggbb` or `#rrggbbaa`: nothing that could load a resource. */
export function isColor(value: unknown): value is string {
  return typeof value === "string" && /^#(?:[0-9a-f]{3}|[0-9a-f]{6}|[0-9a-f]{8})$/i.test(value);
}

/** `#rgb` → `#rrggbb` (for `<input type="color">`); others as they are. */
export function toHex6(value: string): string {
  const v = value.toLowerCase();
  if (v.length === 4) return `#${v[1]}${v[1]}${v[2]}${v[2]}${v[3]}${v[3]}`;
  return v.slice(0, 7);
}

/** Keeps only known variables with valid colours. */
function cleanColors(raw: unknown): Theme["colors"] {
  const colors: Theme["colors"] = {};
  if (!raw || typeof raw !== "object") return colors;
  for (const name of THEME_VARS) {
    const value = (raw as Record<string, unknown>)[name];
    if (isColor(value)) colors[name] = value.toLowerCase();
  }
  return colors;
}

function cleanName(raw: unknown): string {
  const name = typeof raw === "string" ? raw.replace(/\s+/g, " ").trim() : "";
  return name.slice(0, THEME_NAME_MAX);
}

/** A theme from untrusted JSON, or null if it isn't one. */
export function parseTheme(raw: unknown, id: string): Theme | null {
  if (!raw || typeof raw !== "object") return null;
  const r = raw as Record<string, unknown>;
  const name = cleanName(r.name);
  if (!name || (r.base !== "light" && r.base !== "dark")) return null;
  return { id, name, base: r.base, colors: cleanColors(r.colors) };
}

export function newThemeId(): string {
  return `custom-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

/**
 * The colours a theme sets itself. A theme that changes the accent but not
 * accent-fg (older and most built-in ones) uses its accent for text and
 * outlines too, rather than the base theme's accent-fg.
 */
export function ownColors(theme: Theme): Theme["colors"] {
  const { colors } = theme;
  return colors.accent && !colors["accent-fg"] ? { ...colors, "accent-fg": colors.accent } : colors;
}

/** All colours of a theme, defaults filled in. */
export function fullColors(theme: Theme): Record<ThemeVar, string> {
  return { ...BASE_COLORS[theme.base], ...ownColors(theme) };
}

/** The JSON of a theme file. */
export function exportTheme(theme: Theme): string {
  return JSON.stringify(
    { [FILE_TAG]: 1, name: theme.name, base: theme.base, colors: fullColors(theme) },
    null,
    2,
  );
}

/** Reads a theme file; throws if it isn't one. */
export function importTheme(text: string): Theme {
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    throw new Error("invalid_theme");
  }
  if (!raw || typeof raw !== "object" || (raw as Record<string, unknown>)[FILE_TAG] !== 1) {
    throw new Error("invalid_theme");
  }
  const theme = parseTheme(raw, newThemeId());
  if (!theme) throw new Error("invalid_theme");
  return theme;
}

interface Stored {
  choice: ThemeChoice;
  custom: Theme[];
}

function load(): Stored {
  try {
    const raw = JSON.parse(localStorage.getItem(STORE_KEY) ?? "{}") as Partial<Stored>;
    const custom = (Array.isArray(raw.custom) ? raw.custom : [])
      .map((t: unknown) => {
        const id = (t as { id?: unknown })?.id;
        return typeof id === "string" && id.startsWith("custom-") ? parseTheme(t, id) : null;
      })
      .filter((t): t is Theme => t !== null)
      .slice(0, MAX_CUSTOM_THEMES);
    const choice = typeof raw.choice === "string" ? raw.choice : "system";
    return { choice, custom };
  } catch {
    return { choice: "system", custom: [] };
  }
}

export const useTheme = create<Stored>(() => load());

function save(): void {
  try {
    localStorage.setItem(STORE_KEY, JSON.stringify(useTheme.getState()));
  } catch {
    // Applies to this tab only.
  }
}

export function allThemes(custom: Theme[]): Theme[] {
  return [...BUILTIN_THEMES, ...custom];
}

export function findTheme(id: string, custom: Theme[]): Theme | undefined {
  return allThemes(custom).find((t) => t.id === id);
}

export function chooseTheme(choice: ThemeChoice): void {
  useTheme.setState({ choice });
  save();
}

/** Adds or replaces a custom theme. */
export function saveCustomTheme(theme: Theme): void {
  const custom = useTheme.getState().custom;
  const at = custom.findIndex((t) => t.id === theme.id);
  if (at < 0 && custom.length >= MAX_CUSTOM_THEMES) throw new Error("too_many_themes");
  const clean: Theme = { ...theme, name: cleanName(theme.name) || "Theme", colors: cleanColors(theme.colors) };
  const next = at < 0 ? [...custom, clean] : custom.map((t, i) => (i === at ? clean : t));
  useTheme.setState({ custom: next });
  save();
}

export function deleteCustomTheme(id: string): void {
  const { custom, choice } = useTheme.getState();
  useTheme.setState({ custom: custom.filter((t) => t.id !== id), choice: choice === id ? "system" : choice });
  save();
}

const darkQuery = typeof window !== "undefined" && window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)") : null;

/** The theme in effect for a choice (system → light or dark). */
export function resolveTheme(choice: ThemeChoice, custom: Theme[], systemDark: boolean): Theme {
  const fallback = systemDark ? DARK : LIGHT;
  if (choice === "system") return fallback;
  return findTheme(choice, custom) ?? fallback;
}

/** Sets the page's colour variables; `preview` wins over the choice. */
export function applyTheme(preview?: Theme | null): void {
  const { choice, custom } = useTheme.getState();
  const theme = preview ?? resolveTheme(choice, custom, darkQuery?.matches ?? false);
  const root = document.documentElement;
  root.dataset.scheme = theme.base;
  root.style.colorScheme = theme.base;
  const colors = ownColors(theme);
  for (const name of THEME_VARS) {
    const value = colors[name];
    if (value) root.style.setProperty(`--${name}`, value);
    else root.style.removeProperty(`--${name}`);
  }
}

/** Applies the theme now and whenever it or the system mode changes. */
export function startTheming(): void {
  applyTheme();
  useTheme.subscribe(() => applyTheme());
  darkQuery?.addEventListener("change", () => applyTheme());
  // Other tabs changed the theme.
  window.addEventListener("storage", (e) => {
    if (e.key === STORE_KEY) useTheme.setState(load());
  });
}
