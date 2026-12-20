import { useTranslation } from "react-i18next";

import type { PermissionName } from "../../api/types";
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
  grantable,
}: {
  value: string;
  onChange: (value: string) => void;
  disabled?: boolean;
  /** Permissions the editor may hand out; others can only be removed. */
  grantable?: (name: PermissionName) => boolean;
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
              disabled={
                disabled ||
                (!hasBit(value, name) && grantable?.(name) === false)
              }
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

/** Allow / inherit / deny switches for a channel or category overwrite. */
export function OverwriteGrid({
  allow,
  deny,
  onChange,
  disabled,
  grantable,
  inherited,
}: {
  allow: string;
  deny: string;
  onChange: (next: { allow: string; deny: string }) => void;
  disabled?: boolean;
  /** Permissions the editor holds in this channel; only those can be changed. */
  grantable?: (name: PermissionName) => boolean;
  /** What the channel's category sets for this target. */
  inherited?: { allow: string; deny: string };
}) {
  const { t } = useTranslation();
  return (
    <ul className="perm-list">
      {CHANNEL_PERMISSIONS.map((name) => {
        const current = overwriteState(allow, deny, name);
        const parent = inherited ? overwriteState(inherited.allow, inherited.deny, name) : "inherit";
        return (
          <li key={name} className="perm-row">
            <span>
              <span className="perm-name">{t(`perms.${name}.name`)}</span>
              <span className="muted small">{t(`perms.${name}.description`)}</span>
              {current === "inherit" && parent !== "inherit" && (
                <span className={`small perm-inherited ${parent}`}>
                  <Icon name={SYMBOL[parent]} size={12} />
                  {t(parent === "allow" ? "settings.overwrite.categoryAllows" : "settings.overwrite.categoryDenies")}
                </span>
              )}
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
                  disabled={disabled || grantable?.(name) === false}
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
