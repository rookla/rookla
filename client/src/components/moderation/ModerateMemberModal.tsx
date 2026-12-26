import { useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import { ban, kick } from "../../api/moderation";
import type { User } from "../../api/types";
import type { GuildEntry } from "../../store/chat";
import { useApiFor } from "../../store/session";
import { Modal, onTabListKey } from "../common";
import { useAction } from "../useAction";

/** Purge options for "delete recent messages" when banning, in seconds. */
const PURGE_OPTIONS = [0, 3600, 86400, 7 * 86400] as const;

export function ModerateMemberModal({
  guild,
  user,
  canKick,
  canBan,
  onClose,
}: {
  guild: GuildEntry;
  user: User;
  canKick: boolean;
  canBan: boolean;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const api = useApiFor(guild.server);
  const [mode, setMode] = useState<"kick" | "ban">(canKick ? "kick" : "ban");
  const [reason, setReason] = useState("");
  const [purge, setPurge] = useState<number>(0);
  const { error, busy, run } = useAction();

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    void run(async () => {
      if (mode === "kick") await kick(api, guild.id, user.id, reason.trim() || undefined);
      else await ban(api, guild.id, user.id, reason.trim() || undefined, purge);
      onClose();
    });
  };

  return (
    <Modal title={t("moderation.title", { name: user.display_name })} onClose={onClose}>
      <form className="stack" onSubmit={onSubmit}>
        <p className="muted small">{user.handle}</p>
        <p className="muted small">{t("moderation.inGuild", { name: guild.name })}</p>
        <div className="tabs" role="tablist" onKeyDown={onTabListKey}>
          {canKick && (
            <button
              type="button"
              role="tab"
              aria-selected={mode === "kick"}
              tabIndex={mode === "kick" ? 0 : -1}
              className={mode === "kick" ? "active" : ""}
              onClick={() => setMode("kick")}
            >
              {t("moderation.kick")}
            </button>
          )}
          {canBan && (
            <button
              type="button"
              role="tab"
              aria-selected={mode === "ban"}
              tabIndex={mode === "ban" ? 0 : -1}
              className={mode === "ban" ? "active" : ""}
              onClick={() => setMode("ban")}
            >
              {t("moderation.ban")}
            </button>
          )}
        </div>
        <p className="muted small">{mode === "kick" ? t("moderation.kickHint") : t("moderation.banHint")}</p>
        <label>
          {t("moderation.reason")}
          <input value={reason} maxLength={512} onChange={(e) => setReason(e.target.value)} />
        </label>
        {mode === "ban" && (
          <label>
            {t("moderation.purge")}
            <select value={purge} onChange={(e) => setPurge(Number(e.target.value))}>
              {PURGE_OPTIONS.map((secs) => (
                <option key={secs} value={secs}>
                  {t(`moderation.purgeOption.${secs}`)}
                </option>
              ))}
            </select>
          </label>
        )}
        {error && <p className="error">{error}</p>}
        <div className="actions">
          <button type="button" className="secondary" onClick={onClose}>
            {t("common.cancel")}
          </button>
          <button type="submit" className="danger" disabled={busy}>
            {mode === "kick" ? t("moderation.kick") : t("moderation.ban")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
