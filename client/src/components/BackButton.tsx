import { useTranslation } from "react-i18next";

import { showNav, useNarrow } from "../store/mobile";
import { Icon } from "./icons";

/** Back to the channel list; only in the one-pane layout of narrow screens. */
export function BackButton() {
  const { t } = useTranslation();
  const narrow = useNarrow();
  if (!narrow) return null;
  return (
    <button type="button" className="icon-button back-button" title={t("common.back")} aria-label={t("common.back")} onClick={showNav}>
      <Icon name="back" />
    </button>
  );
}
