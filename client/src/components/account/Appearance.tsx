import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import {
  allThemes,
  applyTheme,
  BASE_COLORS,
  chooseTheme,
  deleteCustomTheme,
  exportTheme,
  importTheme,
  isColor,
  newThemeId,
  resolveTheme,
  saveCustomTheme,
  THEME_NAME_MAX,
  THEME_VARS,
  toHex6,
  useTheme,
  type Theme,
  type ThemeVar,
} from "../../store/theme";
import { LanguageSwitcher } from "../LanguageSwitcher";
import { Modal } from "../common";
import { confirmDialog } from "../dialogs";

const systemDark = () => window.matchMedia?.("(prefers-color-scheme: dark)").matches ?? false;

/** All colours of a theme, defaults filled in. */
function fullColors(theme: Theme): Record<ThemeVar, string> {
  return { ...BASE_COLORS[theme.base], ...theme.colors };
}

/** A tiny picture of a theme: rail, sidebar, chat and accent. */
function Swatch({ theme }: { theme: Theme }) {
  const c = fullColors(theme);
  return (
    <span className="theme-swatch" aria-hidden="true" style={{ background: c.bg, borderColor: c.border }}>
      <span style={{ background: c.rail }} />
      <span style={{ background: c.surface }} />
      <span className="theme-swatch-main">
        <span style={{ background: c.muted }} />
        <span style={{ background: c.text }} />
        <span style={{ background: c.accent }} />
      </span>
    </span>
  );
}

function themeName(t: (k: string) => string, theme: Theme): string {
  return theme.id.startsWith("custom-") ? theme.name : t(`appearance.themes.${theme.id}`);
}

function download(name: string, text: string) {
  const url = URL.createObjectURL(new Blob([text], { type: "application/json" }));
  const a = document.createElement("a");
  a.href = url;
  a.download = `${name.replace(/[^\w.-]+/g, "-").toLowerCase() || "theme"}.rookla-theme.json`;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

function ThemeEditor({ initial, onClose }: { initial: Theme; onClose: () => void }) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState<Theme>(initial);
  const [error, setError] = useState<string | null>(null);
  const colors = fullColors(draft);

  // Live preview while editing; the saved theme comes back on close.
  useEffect(() => applyTheme(draft), [draft]);
  useEffect(() => () => applyTheme(), []);

  const set = (name: ThemeVar, value: string) => setDraft((d) => ({ ...d, colors: { ...d.colors, [name]: value } }));

  return (
    <Modal title={t("appearance.editorTitle")} onClose={onClose} wide>
      <form
        className="stack"
        onSubmit={(e) => {
          e.preventDefault();
          try {
            saveCustomTheme({ ...draft, colors: colors });
            chooseTheme(draft.id);
            onClose();
          } catch {
            setError(t("appearance.tooMany"));
          }
        }}
      >
        <div className="field-row">
          <label>
            {t("appearance.name")}
            <input value={draft.name} required maxLength={THEME_NAME_MAX} onChange={(e) => setDraft({ ...draft, name: e.target.value })} />
          </label>
          <label>
            {t("appearance.base")}
            <select value={draft.base} onChange={(e) => setDraft({ ...draft, base: e.target.value as Theme["base"] })}>
              <option value="light">{t("appearance.themes.light")}</option>
              <option value="dark">{t("appearance.themes.dark")}</option>
            </select>
          </label>
        </div>
        <div className="theme-colors">
          {THEME_VARS.map((name) => {
            const value = colors[name];
            return (
              <div key={name} className="theme-color">
                <input
                  type="color"
                  value={toHex6(value)}
                  aria-label={t(`appearance.vars.${name}`)}
                  onChange={(e) => set(name, e.target.value)}
                />
                <label>
                  <span className="small">{t(`appearance.vars.${name}`)}</span>
                  <input
                    className={isColor(value) ? "" : "invalid"}
                    defaultValue={value}
                    key={value}
                    maxLength={9}
                    spellCheck={false}
                    onBlur={(e) => {
                      const v = e.target.value.trim().toLowerCase();
                      if (isColor(v)) set(name, v);
                      else e.target.value = value;
                    }}
                  />
                </label>
              </div>
            );
          })}
        </div>
        <p className="muted small">{t("appearance.editorHint")}</p>
        {error && <p className="error">{error}</p>}
        <div className="actions">
          <button type="button" className="secondary" onClick={onClose}>
            {t("common.cancel")}
          </button>
          <button type="submit" disabled={!draft.name.trim()}>
            {t("common.save")}
          </button>
        </div>
      </form>
    </Modal>
  );
}

function Themes() {
  const { t } = useTranslation();
  const choice = useTheme((s) => s.choice);
  const custom = useTheme((s) => s.custom);
  const [editing, setEditing] = useState<Theme | null>(null);
  const [error, setError] = useState<string | null>(null);
  const file = useRef<HTMLInputElement>(null);
  const themes = allThemes(custom);
  const current = resolveTheme(choice, custom, systemDark());

  const option = (id: string, label: string, theme: Theme) => (
    <label key={id} className={choice === id ? "theme-option selected" : "theme-option"}>
      <input type="radio" name="theme" checked={choice === id} onChange={() => chooseTheme(id)} />
      <Swatch theme={theme} />
      <span className="theme-label">{label}</span>
    </label>
  );

  async function remove(theme: Theme) {
    const ok = await confirmDialog({
      title: t("appearance.deleteTitle"),
      message: t("appearance.deleteConfirm", { name: theme.name }),
      confirmLabel: t("appearance.delete"),
      danger: true,
    });
    if (ok) deleteCustomTheme(theme.id);
  }

  return (
    <div className="stack">
      <h3 className="section-title">{t("appearance.theme")}</h3>
      <div className="theme-grid" role="radiogroup" aria-label={t("appearance.theme")}>
        {option("system", t("appearance.system"), resolveTheme("system", [], systemDark()))}
        {themes.map((theme) => option(theme.id, themeName(t, theme), theme))}
      </div>
      <div className="actions start">
        <button
          type="button"
          className="secondary"
          onClick={() =>
            setEditing({
              ...current,
              id: newThemeId(),
              name: t("appearance.copyName", { name: themeName(t, current) }).slice(0, THEME_NAME_MAX),
              colors: fullColors(current),
            })
          }
        >
          {t("appearance.create")}
        </button>
        <button type="button" className="secondary" onClick={() => file.current?.click()}>
          {t("appearance.import")}
        </button>
        <button type="button" className="secondary" onClick={() => download(themeName(t, current), exportTheme({ ...current, name: themeName(t, current) }))}>
          {t("appearance.export")}
        </button>
        {current.id.startsWith("custom-") && choice === current.id && (
          <>
            <button type="button" className="secondary" onClick={() => setEditing(current)}>
              {t("appearance.edit")}
            </button>
            <button type="button" className="danger" onClick={() => void remove(current)}>
              {t("appearance.delete")}
            </button>
          </>
        )}
      </div>
      <p className="muted small">{t("appearance.hint")}</p>
      {error && <p className="error small">{error}</p>}
      <input
        ref={file}
        type="file"
        accept=".json,application/json"
        hidden
        onChange={(e) => {
          const picked = e.target.files?.[0];
          e.target.value = "";
          if (!picked) return;
          if (picked.size > 64 * 1024) {
            setError(t("appearance.invalidFile"));
            return;
          }
          void picked.text().then((text) => {
            try {
              const theme = importTheme(text);
              saveCustomTheme(theme);
              chooseTheme(theme.id);
              setError(null);
            } catch (err) {
              setError(t((err as Error).message === "too_many_themes" ? "appearance.tooMany" : "appearance.invalidFile"));
            }
          });
        }}
      />
      {editing && <ThemeEditor initial={editing} onClose={() => setEditing(null)} />}
    </div>
  );
}

export function Appearance() {
  const { t } = useTranslation();
  return (
    <div className="stack">
      <h3 className="section-title">{t("language.label")}</h3>
      <LanguageSwitcher hideLabel />
      <Themes />
    </div>
  );
}
