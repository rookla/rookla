import { useTranslation } from "react-i18next";

import type { NotificationLevel } from "../api/types";
import { guildOfChannel, guildPrefs, serverOf, useChat, type Key } from "../store/chat";
import { useSession } from "../store/session";
import { Modal } from "./common";
import { dmTitle } from "./Sidebar";
import { useAction } from "./useAction";

const LEVELS: NotificationLevel[] = ["all", "mentions", "nothing"];

/** Saves a guild's, channel's or DM's notification setting on its server. */
export async function saveNotificationSetting(
  targetKey: Key,
  next: { level: NotificationLevel | null; muted: boolean },
): Promise<void> {
  const server = serverOf(targetKey);
  const { clients, api } = useSession.getState();
  const client = clients[server] ?? (api?.serverName === server ? api : undefined);
  if (!client) throw new Error("not connected");
  const updated = await client.setNotificationSetting(targetKey.slice(server.length + 1), next.level, next.muted);
  useChat.getState().apply({ t: "NOTIFICATION_SETTING_UPDATE", d: updated }, server);
}

/** Mutes or unmutes, keeping the level. */
export function setMuted(targetKey: Key, muted: boolean): Promise<void> {
  const level = useChat.getState().notificationSettings[targetKey]?.level ?? null;
  return saveNotificationSetting(targetKey, { level, muted });
}

/**
 * Notification level and mute for a guild, a guild channel or a DM (by
 * store key). Saved on the server hosting it, so all devices share it.
 */
export function NotificationSettingsModal({ targetKey, onClose }: { targetKey: Key; onClose: () => void }) {
  const { t } = useTranslation();
  const setting = useChat((s) => s.notificationSettings[targetKey]);
  const guild = useChat((s) => s.guilds[targetKey]);
  const dm = useChat((s) => s.dms[targetKey]);
  const me = useChat((s) => s.me);
  const parent = useChat((s) => (guild || dm ? undefined : guildOfChannel(s, targetKey)));
  const parentLevel = useChat((s) => (parent ? guildPrefs(s, parent.key).level : null));
  const channel = parent?.channels.find((c) => c.key === targetKey);
  const { error, busy, run } = useAction();

  const level = setting?.level ?? null;
  const muted = !!setting?.muted;

  const title = guild
    ? t("notifications.forGuild", { name: guild.name })
    : dm
      ? t("notifications.forDm", { name: dmTitle(dm, me) })
      : t("notifications.forChannel", { name: channel?.name ?? "" });
  // What "no own level" means here.
  const fallback: NotificationLevel = parentLevel ?? (dm ? "all" : "mentions");
  const fallbackLabel = parent
    ? t("notifications.levels.inherit", { level: t(`notifications.levels.${fallback}`) })
    : t("notifications.levels.default", { level: t(`notifications.levels.${fallback}`) });

  const save = (next: { level: NotificationLevel | null; muted: boolean }) =>
    void run(() => saveNotificationSetting(targetKey, next));

  const options: (NotificationLevel | null)[] = [null, ...LEVELS];
  return (
    <Modal title={title} onClose={onClose}>
      <div className="stack">
        <label className="check-row">
          <input
            type="checkbox"
            checked={muted}
            disabled={busy}
            onChange={(e) => save({ level, muted: e.target.checked })}
          />
          <span>
            {t("notifications.mute")}
            <span className="muted small"> — {t("notifications.muteHint")}</span>
          </span>
        </label>
        <fieldset className="choice-list" disabled={busy}>
          <legend>{t("notifications.level")}</legend>
          {options.map((option) => (
            <label key={option ?? "inherit"}>
              <input
                type="radio"
                name={`level-${targetKey}`}
                checked={level === option}
                onChange={() => save({ level: option, muted })}
              />
              <span>{option ? t(`notifications.levels.${option}`) : fallbackLabel}</span>
            </label>
          ))}
        </fieldset>
        <p className="muted small">{t("notifications.syncHint")}</p>
        {error && <p className="error small">{error}</p>}
      </div>
    </Modal>
  );
}
