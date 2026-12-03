import { useTranslation } from "react-i18next";

import {
  CHANNEL_PERMISSIONS,
  hasBit,
  overwriteState,
  ROLE_PERMISSIONS,
  setOverwriteState,
  toggleBit,
  type OverwriteState,
} from "../../api/permissions";
import { Icon, type IconName } from "../icons";

/** Checkbox list for the permissions of a role. */
export function PermissionChecklist({
  value,
  onChange,
  disabled,
}: {
  value: string;
  onChange: (value: string) => void;
  disabled?: boolean;
}) {
  const { t } = useTranslation();
  return (
    <ul className="perm-list">
      {ROLE_PERMISSIONS.map((name) => (
        <li key={name}>
          <label className="perm-row">
            <span>
              <span className="perm-name">{t(`perms.${name}.name`)}</span>
              <span className="muted small">{t(`perms.${name}.description`)}</span>
            </span>
            <input
              type="checkbox"
              checked={hasBit(value, name)}
              disabled={disabled}
              onChange={(e) => onChange(toggleBit(value, name, e.target.checked))}
            />
          </label>
        </li>
      ))}
    </ul>
  );
}

const STATES: OverwriteState[] = ["deny", "inherit", "allow"];
const SYMBOL: Record<OverwriteState, IconName> = { deny: "close", inherit: "slash", allow: "check" };

/** Allow / inherit / deny switches for a channel overwrite. */
export function OverwriteGrid({
  allow,
  deny,
  onChange,
  disabled,
}: {
  allow: string;
  deny: string;
  onChange: (next: { allow: string; deny: string }) => void;
  disabled?: boolean;
}) {
  const { t } = useTranslation();
  return (
    <ul className="perm-list">
      {CHANNEL_PERMISSIONS.map((name) => {
        const current = overwriteState(allow, deny, name);
        return (
          <li key={name} className="perm-row">
            <span>
              <span className="perm-name">{t(`perms.${name}.name`)}</span>
              <span className="muted small">{t(`perms.${name}.description`)}</span>
            </span>
            <span className="tri-state" role="radiogroup" aria-label={t(`perms.${name}.name`)}>
              {STATES.map((state) => (
                <button
                  key={state}
                  type="button"
                  role="radio"
                  aria-checked={current === state}
                  title={t(`settings.overwrite.${state}`)}
                  aria-label={t(`settings.overwrite.${state}`)}
                  className={`tri ${state} ${current === state ? "on" : ""}`}
                  disabled={disabled}
                  onClick={() => onChange(setOverwriteState(allow, deny, name, state))}
                >
                  <Icon name={SYMBOL[state]} size={14} />
                </button>
              ))}
            </span>
          </li>
        );
      })}
    </ul>
  );
}
