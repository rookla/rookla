import { useTranslation } from "react-i18next";

import { showMembers, useCompact } from "../store/mobile";
import { Icon } from "./icons";

/** Opens the member list; only where the window is too narrow for its column. */
export function MembersButton() {
  const { t } = useTranslation();
  const compact = useCompact();
  if (!compact) return null;
  return (
    <button type="button" className="icon-button header-members" title={t("members.show")} aria-label={t("members.show")} onClick={showMembers}>
      <Icon name="members" />
    </button>
  );
}
