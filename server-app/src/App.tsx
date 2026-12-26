import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { api, CmdError, errorText, type AppInfo } from "./api";
import { Dashboard } from "./Dashboard";
import { LANGUAGES } from "./i18n";
import { Setup } from "./Setup";

function LanguageSwitcher() {
  const { t, i18n } = useTranslation();
  return (
    <select
      className="language"
      aria-label={t("app.language")}
      value={i18n.resolvedLanguage}
      onChange={(e) => void i18n.changeLanguage(e.target.value)}
    >
      {Object.entries(LANGUAGES).map(([code, name]) => (
        <option key={code} value={code}>
          {name}
        </option>
      ))}
    </select>
  );
}

/** The app's state can't be read, e.g. a damaged settings.json. */
function Unreadable({ error, refresh }: { error: unknown; refresh: () => Promise<void> }) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<unknown>(null);

  async function restore() {
    setBusy(true);
    setFailed(null);
    try {
      await api.restoreBackup();
      await refresh();
    } catch (err) {
      setFailed(err);
    }
    setBusy(false);
  }

  return (
    <div className="card stack">
      <h2>{t("unreadable.title")}</h2>
      <p className="error">{errorText(t, error)}</p>
      <p>{t("unreadable.text")}</p>
      <div className="row">
        <button type="button" disabled={busy} onClick={() => void restore()}>
          {busy ? t("common.working") : t("setup.restore")}
        </button>
        <button type="button" className="secondary" onClick={() => void api.openLogsFolder().catch(setFailed)}>
          {t("unreadable.logs")}
        </button>
      </div>
      {failed !== null && <p className="error">{errorText(t, failed)}</p>}
    </div>
  );
}

export function App() {
  const { t, i18n } = useTranslation();
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [error, setError] = useState<unknown>(null);
  // Stay in the wizard while it sets up (settings exist before it's done).
  const [settingUp, setSettingUp] = useState(false);

  const refresh = useCallback(async () => {
    try {
      setInfo(await api.info());
      setError(null);
    } catch (err) {
      setError(err);
    }
  }, []);

  useEffect(() => {
    document.documentElement.lang = i18n.resolvedLanguage ?? "en";
  }, [i18n.resolvedLanguage]);

  useEffect(() => {
    void api.info().then(setInfo, setError);
    const timer = window.setInterval(() => void refresh(), 2500);
    return () => window.clearInterval(timer);
  }, [refresh]);

  // Other errors pass while there is something to show.
  const unreadable = error !== null && (!info || (error instanceof CmdError && error.code === "settings_unreadable"));

  return (
    <div className="app">
      <header className="topbar">
        <img src="/icon.svg" alt="" className="logo" />
        <h1>{t("app.name")}</h1>
        <div className="spacer" />
        <LanguageSwitcher />
      </header>
      <main>
        {unreadable ? (
          <Unreadable error={error} refresh={refresh} />
        ) : !info ? (
          <p className="muted">{t("common.loading")}</p>
        ) : info.settings?.setup_done && !settingUp ? (
          <Dashboard info={info} refresh={refresh} />
        ) : (
          <Setup info={info} refresh={refresh} onBusy={setSettingUp} />
        )}
      </main>
    </div>
  );
}
