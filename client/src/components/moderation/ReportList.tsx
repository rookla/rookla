import { useState } from "react";
import { useTranslation } from "react-i18next";

import type { Report, ResolveRequest } from "../../api/moderation";
import { useAction } from "../useAction";

/** A queue of reports with resolve / dismiss (and optional escalate). */
export function ReportList({
  reports,
  onResolve,
  onEscalate,
}: {
  reports: Report[];
  onResolve?: (report: Report, req: ResolveRequest) => Promise<void>;
  onEscalate?: (report: Report) => Promise<void>;
}) {
  const { t } = useTranslation();
  if (reports.length === 0) return <p className="muted">{t("reports.empty")}</p>;
  return (
    <ul className="report-list">
      {reports.map((r) => (
        <ReportItem key={r.id} report={r} onResolve={onResolve} onEscalate={onEscalate} />
      ))}
    </ul>
  );
}

function ReportItem({
  report,
  onResolve,
  onEscalate,
}: {
  report: Report;
  onResolve?: (report: Report, req: ResolveRequest) => Promise<void>;
  onEscalate?: (report: Report) => Promise<void>;
}) {
  const { t, i18n } = useTranslation();
  const [resolution, setResolution] = useState("");
  const [deleteMessage, setDeleteMessage] = useState(false);
  const { error, busy, run } = useAction();
  const date = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "short", timeStyle: "short" });
  const open = report.status === "open";

  const resolve = (status: "resolved" | "dismissed") =>
    onResolve &&
    void run(() =>
      onResolve(report, {
        status,
        resolution: resolution.trim() || undefined,
        delete_message: status === "resolved" && deleteMessage,
      }),
    );

  return (
    <li className="report">
      <div className="report-meta">
        <span className="badge">{t(`reports.categories.${report.category}`)}</span>
        {report.escalated && <span className="badge warn">{t("reports.escalated")}</span>}
        {report.content_unverified && (
          <span className="badge" title={t("reports.unverifiedHint")}>
            {t("reports.unverified")}
          </span>
        )}
        {!open && <span className="badge">{t(`reports.status.${report.status}`)}</span>}
        <span className="muted small">{date.format(new Date(report.created_at))}</span>
      </div>
      <blockquote className="quote">
        <strong title={report.reported_user.handle}>{report.reported_user.display_name}</strong>
        <span>{report.message_content}</span>
      </blockquote>
      <div className="small">
        {t("reports.by", { name: report.reporter.display_name })}
        {report.reason && <>: „{report.reason}“</>}
      </div>
      {report.resolution && <div className="muted small">{t("reports.resolution")}: {report.resolution}</div>}
      {open && onResolve && (
        <div className="stack">
          <input
            value={resolution}
            maxLength={1024}
            placeholder={t("reports.resolutionPlaceholder")}
            onChange={(e) => setResolution(e.target.value)}
          />
          <label className="check-row">
            <input type="checkbox" checked={deleteMessage} onChange={(e) => setDeleteMessage(e.target.checked)} />
            <span>{t("reports.deleteMessage")}</span>
          </label>
          {error && <p className="error small">{error}</p>}
          <div className="actions">
            {onEscalate && !report.escalated && (
              <button type="button" className="secondary" disabled={busy} onClick={() => void run(() => onEscalate(report))}>
                {t("reports.escalateAction")}
              </button>
            )}
            <button type="button" className="secondary" disabled={busy} onClick={() => resolve("dismissed")}>
              {t("reports.dismiss")}
            </button>
            <button type="button" className="danger" disabled={busy} onClick={() => resolve("resolved")}>
              {t("reports.resolve")}
            </button>
          </div>
        </div>
      )}
    </li>
  );
}
