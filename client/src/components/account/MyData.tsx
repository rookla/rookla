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
  const connectRemote = useSession((s) => s.connectRemote);
  const exporting = useAction();
  const deleting = useAction();
  const [password, setPassword] = useState("");
  const [deleteMessages, setDeleteMessages] = useState(false);
  const [exportWarning, setExportWarning] = useState<string | null>(null);

  if (!api) return null;

  // One file with the export of the home server and of every other server
  // that knows the account (guilds and conversations hosted there).
  const onExport = () =>
    void exporting.run(async () => {
      setExportWarning(null);
      // A failed lookup must not look like "no other servers": the file
      // says so, and so does the dialog.
      let serverListError: string | null = null;
      const servers = await api.federatedServers().catch((err: unknown) => {
        serverListError = err instanceof Error ? err.message : String(err);
        return [] as string[];
      });
      const exports: unknown[] = [await exportData(api)];
      const unreachable: { server: string; error: string }[] = [];
      for (const server of servers) {
        try {
          exports.push(await exportData(await connectRemote(server)));
        } catch (err) {
          unreachable.push({ server, error: err instanceof Error ? err.message : String(err) });
        }
      }
      const date = new Date().toISOString().slice(0, 10);
      download(`rookla-export-${api.serverName.replace(/[^a-z0-9.-]/gi, "_")}-${date}.json`, {
        format: "rookla-export-bundle/1",
        exported_at: new Date().toISOString(),
        servers: exports,
        unreachable,
        ...(serverListError ? { complete: false, server_list_error: serverListError } : {}),
      });
      if (serverListError) setExportWarning(t("data.exportNoServerList"));
      else if (unreachable.length > 0) {
        setExportWarning(t("data.exportUnreachable", { servers: unreachable.map((u) => u.server).join(", ") }));
      }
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
        {exportWarning && <p className="error">{exportWarning}</p>}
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
