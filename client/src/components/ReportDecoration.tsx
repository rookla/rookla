import { useState } from "react";
import { useTranslation } from "react-i18next";

import { reportDecoration } from "../api/decorations";
import { useSession } from "../store/session";
import { Modal } from "./common";
import { useAction } from "./useAction";

/** A link that reports a decoration image to this server's reviewers. */
export function ReportDecoration({ hash, label }: { hash: string; label: string }) {
  const { t } = useTranslation();
  const api = useSession((s) => s.api);
  const [open, setOpen] = useState(false);
  const [sent, setSent] = useState(false);
  const [reason, setReason] = useState("");
  const { error, busy, run } = useAction();

  if (sent) return <span className="muted small">{t("decorations.reportSent")}</span>;
  return (
    <>
      <button type="button" className="link-button small" onClick={() => setOpen(true)}>
        {label}
      </button>
      {open && api && (
        <Modal title={t("decorations.reportTitle")} onClose={() => setOpen(false)}>
          <form
            className="stack"
            onSubmit={(e) => {
              e.preventDefault();
              void run(async () => {
                await reportDecoration(api, hash, reason.trim());
                setOpen(false);
                setSent(true);
              });
            }}
          >
            <p className="muted small">{t("decorations.reportHint")}</p>
            <label>
              {t("decorations.reportReason")}
              <textarea rows={3} maxLength={512} value={reason} onChange={(e) => setReason(e.target.value)} />
            </label>
            {error && <p className="error">{error}</p>}
            <div className="actions">
              <button type="button" className="secondary" onClick={() => setOpen(false)}>
                {t("common.cancel")}
              </button>
              <button type="submit" disabled={busy}>
                {t("decorations.report")}
              </button>
            </div>
          </form>
        </Modal>
      )}
    </>
  );
}
