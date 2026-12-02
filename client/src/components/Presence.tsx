import { useTranslation } from "react-i18next";

import type { PresenceStatus, User } from "../api/types";
import { effectiveStatus, MY_STATUSES, usePresence, usePresenceOf, type MyStatus } from "../store/presence";
import { Avatar } from "./common";

/** A small coloured dot; the label is for screen readers. */
export function StatusDot({ status }: { status: PresenceStatus }) {
  const { t } = useTranslation();
  const shown = status === "invisible" ? "offline" : status;
  return <span className={`status-dot status-${shown}`} role="img" aria-label={t(`presence.${shown}`)} title={t(`presence.${shown}`)} />;
}

/** An avatar with the user's online status at `server`. */
export function PresenceAvatar({
  server,
  user,
  name,
  size = 36,
}: {
  server: string | undefined;
  user: Pick<User, "id" | "handle" | "avatar"> | undefined;
  name: string;
  size?: number;
}) {
  const status = usePresenceOf(server, user?.id);
  return (
    <span className="avatar-wrap">
      <Avatar name={name} user={user} size={size} />
      <StatusDot status={status} />
    </span>
  );
}

/** My own avatar with the status I chose. */
export function MyAvatar({ user, size = 32 }: { user: Pick<User, "handle" | "avatar" | "display_name">; size?: number }) {
  const status = usePresence((s) => effectiveStatus(s.pref, s.away));
  return (
    <span className="avatar-wrap">
      <Avatar name={user.display_name} user={user} size={size} />
      <StatusDot status={status === "invisible" ? "offline" : status} />
    </span>
  );
}

export function StatusPicker() {
  const { t } = useTranslation();
  const pref = usePresence((s) => s.pref);
  const setPref = usePresence((s) => s.setPref);
  return (
    <label className="status-picker">
      <span className="muted small">{t("presence.label")}</span>
      <select value={pref} onChange={(e) => setPref(e.target.value as MyStatus)}>
        {MY_STATUSES.map((s) => (
          <option key={s} value={s}>
            {t(`presence.choice.${s}`)}
          </option>
        ))}
      </select>
    </label>
  );
}
