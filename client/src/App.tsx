import { useEffect } from "react";
import { useTranslation } from "react-i18next";

import { ConnectForm } from "./components/ConnectForm";
import { LanguageSwitcher } from "./components/LanguageSwitcher";

export function App() {
  const { t, i18n } = useTranslation();

  useEffect(() => {
    document.documentElement.lang = i18n.resolvedLanguage ?? "en";
  }, [i18n.resolvedLanguage]);

  return (
    <div className="app">
      <header className="topbar">
        <h1>{t("app.name")}</h1>
        <LanguageSwitcher />
      </header>
      <main>
        <p className="tagline">{t("app.tagline")}</p>
        <ConnectForm />
      </main>
    </div>
  );
}
