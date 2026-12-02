import { useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import { deleteAccount, exportData } from "../../api/moderation";
import { useSession } from "../../store/session";
import { confirmDialog } from "../dialogs";
import { useAction } from "../useAction";

/** Saves JSON as a file download. */
function download(name: string, data: unknown) {
  const blob = new Blob([JSON.stringify(data, null, 2)], { type: "application/json" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

/** Data export and account deletion (home server). */
export function MyData() {
  const { t } = useTranslation();
  const api = useSession((s) => s.api);
  const signOut = useSession((s) => s.signOut);
  const exporting = useAction();
  const deleting = useAction();
  const [password, setPassword] = useState("");
  const [deleteMessages, setDeleteMessages] = useState(false);

  if (!api) return null;

  const onExport = () =>
    void exporting.run(async () => {
      const data = await exportData(api);
      const date = new Date().toISOString().slice(0, 10);
      download(`rookla-export-${api.serverName.replace(/[^a-z0-9.-]/gi, "_")}-${date}.json`, data);
    });

  const onDelete = async (e: FormEvent) => {
    e.preventDefault();
    const ok = await confirmDialog({
      title: t("data.deleteTitle"),
      message: t(deleteMessages ? "data.deleteConfirmMessages" : "data.deleteConfirm"),
      confirmLabel: t("data.deleteButton"),
      danger: true,
    });
    if (!ok) return;
    await deleting.run(async () => {
      await deleteAccount(api, password, deleteMessages);
      // The server already revoked every session; clean up locally.
      await signOut();
    });
  };

  return (
    <div className="stack">
      <section className="stack">
        <h3>{t("data.exportTitle")}</h3>
        <p className="muted small">{t("data.exportHint")}</p>
        {exporting.error && <p className="error">{exporting.error}</p>}
        <div>
          <button type="button" className="secondary" disabled={exporting.busy} onClick={onExport}>
            {exporting.busy ? t("common.loading") : t("data.exportButton")}
          </button>
        </div>
      </section>
      <section className="stack danger-zone">
        <h3>{t("data.deleteTitle")}</h3>
        <p className="muted small">{t("data.deleteHint")}</p>
        <form className="stack" onSubmit={(e) => void onDelete(e)}>
          <label className="check-row">
            <input type="checkbox" checked={deleteMessages} onChange={(e) => setDeleteMessages(e.target.checked)} />
            {t("data.deleteMessages")}
          </label>
          <label>
            {t("account.currentPassword")}
            <input
              type="password"
              required
              value={password}
              autoComplete="current-password"
              onChange={(e) => setPassword(e.target.value)}
            />
          </label>
          {deleting.error && <p className="error">{deleting.error}</p>}
          <div>
            <button type="submit" className="danger" disabled={deleting.busy || !password}>
              {t("data.deleteButton")}
            </button>
          </div>
        </form>
      </section>
    </div>
  );
}
