import { useEffect } from "react";
import { useTranslation } from "react-i18next";

import { useChat } from "../../store/chat";
import { choosePush, refreshPushStatus, usePush, type PushChoice } from "../../store/push";
import { useAction } from "../useAction";

/** How the Android app gets pushes: off, Firebase or a UnifiedPush distributor. */
export function PushSettings() {
  const { t } = useTranslation();
  const { status, device } = usePush();
  const home = useChat((s) => s.homeServer ?? "");
  const kinds = useChat((s) => (s.homeServer ? (s.pushKinds[s.homeServer] ?? []) : []));
  const { error, busy, run, setError } = useAction();

  useEffect(() => {
    void refreshPushStatus().catch(() => {});
  }, []);

  if (!status) return null;
  const registration = status.registration;
  const value = !device || !registration ? "off" : registration.kind === "fcm" ? "fcm" : `up:${registration.distributor ?? ""}`;
  const fcmOffered = kinds.includes("fcm");
  const upOffered = kinds.includes("unifiedpush");

  const choose = (v: string) => {
    const choice: PushChoice =
      v === "off" ? { kind: "off" } : v === "fcm" ? { kind: "fcm" } : { kind: "unifiedpush", distributor: v.slice(3) };
    void run(() => choosePush(choice)).then((ok) => {
      if (ok) return;
      // Native failures get a clearer text than the generic error.
      const reason = usePush.getState().lastFailure;
      if (reason === "notifications_denied") setError(t("push.denied"));
      else if (reason === "timeout") setError(t("push.timeout"));
    });
  };

  return (
    <div className="stack">
      <h3 className="section-title">{t("push.title")}</h3>
      <label>
        {t("push.via")}
        <select value={value} disabled={busy} onChange={(e) => choose(e.target.value)}>
          <option value="off">{t("push.off")}</option>
          {status.fcm && (
            <option value="fcm" disabled={!fcmOffered}>
              {t("push.fcm")}
            </option>
          )}
          {status.distributors.map((d) => (
            <option key={d.id} value={`up:${d.id}`} disabled={!upOffered}>
              {t("push.unifiedPush", { name: d.name })}
            </option>
          ))}
        </select>
      </label>
      <p className="muted small">{device ? t("push.active", { server: home }) : t("push.inactive")}</p>
      {!kinds.length && <p className="muted small">{t("push.serverOff", { server: home })}</p>}
      {status.fcm && !fcmOffered && upOffered && <p className="muted small">{t("push.fcmOff", { server: home })}</p>}
      {upOffered && !status.distributors.length && <p className="muted small">{t("push.noDistributor")}</p>}
      <p className="muted small">{t("push.hint")}</p>
      {error && <p className="error small">{error}</p>}
    </div>
  );
}
