import { useEffect, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import {
  adminReports,
  adminResolveReport,
  adminUsers,
  suspendUser,
  unsuspendUser,
  type AdminUser,
  type Report,
  type ReportStatus,
} from "../../api/moderation";
import { useApi } from "../../store/session";
import { Avatar, Modal } from "../common";
import { ReportList } from "../moderation/ReportList";
import { useAction } from "../useAction";

type Tab = "reports" | "users";

function Reports() {
  const { t } = useTranslation();
  const api = useApi();
  const [status, setStatus] = useState<ReportStatus>("open");
  const [reports, setReports] = useState<Report[] | null>(null);
  const { error, run } = useAction();

  useEffect(() => {
    void run(async () => setReports(await adminReports(api, status)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, status]);

  return (
    <div className="stack">
      <p className="muted small">{t("admin.reportsHint")}</p>
      <select value={status} aria-label={t("reports.filter")} onChange={(e) => setStatus(e.target.value as ReportStatus)}>
        {(["open", "resolved", "dismissed"] as const).map((s) => (
          <option key={s} value={s}>
            {t(`reports.status.${s}`)}
          </option>
        ))}
      </select>
      {error && <p className="error">{error}</p>}
      {reports === null ? (
        <p className="muted">{t("common.loading")}</p>
      ) : (
        <ReportList
          reports={reports}
          onResolve={async (r, req) => {
            const updated = await adminResolveReport(api, r.id, req);
            setReports((list) => (list ?? []).map((x) => (x.id === updated.id ? updated : x)));
          }}
        />
      )}
    </div>
  );
}

function UserRow({ user, onChange }: { user: AdminUser; onChange: (u: AdminUser) => void }) {
  const { t } = useTranslation();
  const api = useApi();
  const [reason, setReason] = useState("");
  const { error, busy, run } = useAction();

  return (
    <li>
      <Avatar name={user.user.display_name} user={user.user} size={32} />
      <div className="member-admin-body">
        <div className="user-name">
          {user.user.display_name} <span className="muted small">{user.user.handle}</span>
          {user.is_admin && <span className="badge">{t("admin.operator")}</span>}
          {user.suspended && <span className="badge warn">{t("admin.suspended")}</span>}
        </div>
        {user.suspension_reason && <div className="muted small">{user.suspension_reason}</div>}
        {!user.is_admin && (
          <div className="chips">
            {user.suspended ? (
              <button type="button" className="secondary" disabled={busy} onClick={() => void run(async () => onChange(await unsuspendUser(api, user.user.id)))}>
                {t("admin.unsuspend")}
              </button>
            ) : (
              <>
                <input value={reason} maxLength={512} placeholder={t("moderation.reason")} onChange={(e) => setReason(e.target.value)} />
                <button
                  type="button"
                  className="danger"
                  disabled={busy}
                  onClick={() => void run(async () => onChange(await suspendUser(api, user.user.id, reason.trim())))}
                >
                  {t("admin.suspend")}
                </button>
              </>
            )}
          </div>
        )}
        {error && <p className="error small">{error}</p>}
      </div>
    </li>
  );
}

function Users() {
  const { t } = useTranslation();
  const api = useApi();
  const [query, setQuery] = useState("");
  const [users, setUsers] = useState<AdminUser[] | null>(null);
  const { error, busy, run } = useAction();

  const search = (e?: FormEvent) => {
    e?.preventDefault();
    void run(async () => setUsers(await adminUsers(api, query.trim())));
  };

  return (
    <div className="stack">
      <form className="invite-code" onSubmit={search}>
        <input value={query} placeholder={t("admin.searchPlaceholder")} onChange={(e) => setQuery(e.target.value.toLowerCase())} />
        <button type="submit" disabled={busy}>
          {t("admin.search")}
        </button>
      </form>
      <p className="muted small">{t("admin.suspendHint")}</p>
      {error && <p className="error">{error}</p>}
      {users && users.length === 0 && <p className="muted">{t("admin.noUsers")}</p>}
      <ul className="member-admin">
        {users?.map((u) => (
          <UserRow
            key={u.user.id}
            user={u}
            onChange={(updated) => setUsers((list) => (list ?? []).map((x) => (x.user.id === updated.user.id ? updated : x)))}
          />
        ))}
      </ul>
    </div>
  );
}

/** Server operator tools; only offered to users the server marks as admin. */
export function AdminModal({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const [tab, setTab] = useState<Tab>("reports");
  return (
    <Modal title={t("admin.title")} onClose={onClose} wide>
      <div className="tabs" role="tablist">
        {(["reports", "users"] as const).map((id) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={tab === id}
            className={tab === id ? "active" : ""}
            onClick={() => setTab(id)}
          >
            {t(`admin.tabs.${id}`)}
          </button>
        ))}
      </div>
      <div className="stack">
        {tab === "reports" && <Reports />}
        {tab === "users" && <Users />}
      </div>
    </Modal>
  );
}
