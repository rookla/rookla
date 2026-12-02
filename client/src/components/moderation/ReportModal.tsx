import { useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import { REPORT_CATEGORIES, reportMessage, type ReportCategory } from "../../api/moderation";
import type { Message } from "../../api/types";
import { useApi } from "../../store/session";
import { Modal } from "../common";
import { useAction } from "../useAction";

export function ReportModal({
  message,
  content = message.content,
  encrypted = false,
  franking,
  onClose,
}: {
  message: Message;
  /** Text shown to the user (decrypted for encrypted messages). */
  content?: string;
  /** The server only has ciphertext: the decrypted text goes along. */
  encrypted?: boolean;
  /** Lets the server verify the decrypted text (message franking). */
  franking?: { message: string; key: string };
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const api = useApi();
  const [category, setCategory] = useState<ReportCategory>("spam");
  const [reason, setReason] = useState("");
  const [escalate, setEscalate] = useState(false);
  const [done, setDone] = useState(false);
  const { error, busy, run } = useAction();

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    void run(async () => {
      await reportMessage(
        api,
        message.channel_id,
        message.id,
        category,
        reason.trim(),
        escalate,
        encrypted ? content : undefined,
        encrypted ? franking : undefined,
      );
      setDone(true);
    });
  };

  if (done) {
    return (
      <Modal title={t("reports.title")} onClose={onClose}>
        <div className="stack">
          <p>{t("reports.thanks")}</p>
          <div className="actions">
            <button type="button" onClick={onClose}>
              {t("common.close")}
            </button>
          </div>
        </div>
      </Modal>
    );
  }

  return (
    <Modal title={t("reports.title")} onClose={onClose}>
      <form className="stack" onSubmit={onSubmit}>
        <blockquote className="quote">
          <strong>{message.author.display_name}</strong>
          <span>{content}</span>
        </blockquote>
        {encrypted && <p className="muted small">{t("e2ee.reportHint")}</p>}
        <label>
          {t("reports.category")}
          <select value={category} onChange={(e) => setCategory(e.target.value as ReportCategory)}>
            {REPORT_CATEGORIES.map((c) => (
              <option key={c} value={c}>
                {t(`reports.categories.${c}`)}
              </option>
            ))}
          </select>
        </label>
        <label>
          {t("reports.reason")}
          <textarea value={reason} maxLength={512} rows={3} onChange={(e) => setReason(e.target.value)} />
        </label>
        <label className="check-row">
          <input
            type="checkbox"
            checked={escalate || category === "illegal"}
            disabled={category === "illegal"}
            onChange={(e) => setEscalate(e.target.checked)}
          />
          <span>{t("reports.escalate")}</span>
        </label>
        <p className="muted small">{t("reports.hint")}</p>
        {error && <p className="error">{error}</p>}
        <div className="actions">
          <button type="button" className="secondary" onClick={onClose}>
            {t("common.cancel")}
          </button>
          <button type="submit" disabled={busy}>
            {t("reports.submit")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
