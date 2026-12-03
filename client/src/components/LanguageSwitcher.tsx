import { useTranslation } from "react-i18next";

import { SUPPORTED_LANGUAGES } from "../i18n";

/** `hideLabel`: the label is only for screen readers (a heading is nearby). */
export function LanguageSwitcher({ hideLabel }: { hideLabel?: boolean }) {
  const { t, i18n } = useTranslation();

  return (
    <label className={hideLabel ? "language-switcher inline" : "language-switcher"}>
      <span className={hideLabel ? "visually-hidden" : undefined}>{t("language.label")}</span>
      <select
        value={i18n.resolvedLanguage}
        onChange={(e) => void i18n.changeLanguage(e.target.value)}
      >
        {SUPPORTED_LANGUAGES.map((lng) => (
          <option key={lng} value={lng}>
            {t(`language.${lng}`)}
          </option>
        ))}
      </select>
    </label>
  );
}
