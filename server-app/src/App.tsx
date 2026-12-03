import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { api, type AppInfo } from "./api";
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

export function App() {
  const { t, i18n } = useTranslation();
  const [info, setInfo] = useState<AppInfo | null>(null);
  // Stay in the wizard while it sets up (settings exist before it's done).
  const [settingUp, setSettingUp] = useState(false);

  const refresh = useCallback(async () => {
    try {
      setInfo(await api.info());
    } catch {
      // Shown on the next successful refresh.
    }
  }, []);

  useEffect(() => {
    document.documentElement.lang = i18n.resolvedLanguage ?? "en";
  }, [i18n.resolvedLanguage]);

  useEffect(() => {
    void api.info().then(setInfo, () => undefined);
    const timer = window.setInterval(() => void refresh(), 2500);
    return () => window.clearInterval(timer);
  }, [refresh]);

  return (
    <div className="app">
      <header className="topbar">
        <img src="/icon.svg" alt="" className="logo" />
        <h1>{t("app.name")}</h1>
        <div className="spacer" />
        <LanguageSwitcher />
      </header>
      <main>
        {!info ? (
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
