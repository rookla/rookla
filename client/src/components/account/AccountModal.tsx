import { useEffect, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import { changePassword, myReports, updateMe, type Report } from "../../api/moderation";
import { useChat } from "../../store/chat";
import { useSession } from "../../store/session";
import type { ApiClient } from "../../api/client";
import { Modal } from "../common";
import { EncryptionSettings } from "../e2ee/EncryptionSettings";
import { ReportList } from "../moderation/ReportList";
import { useAction } from "../useAction";

type Tab = "profile" | "password" | "encryption" | "reports";

/** Client of the home server, where the account lives. */
function useHomeApi(): ApiClient {
  const api = useSession((s) => s.api);
  if (!api) throw new Error("not logged in");
  return api;
}

function Profile() {
  const { t } = useTranslation();
  const api = useHomeApi();
  const me = useChat((s) => s.me);
  const [name, setName] = useState(me?.display_name ?? "");
  const [saved, setSaved] = useState(false);
  const { error, busy, run } = useAction();

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    setSaved(false);
    void run(async () => {
      const user = await updateMe(api, name.trim());
      useChat.setState((s) => ({
        me: user,
        meByServer: s.homeServer ? { ...s.meByServer, [s.homeServer]: user } : s.meByServer,
      }));
      setSaved(true);
    });
  };

  return (
    <form className="stack" onSubmit={onSubmit}>
      <p className="muted small">{me?.handle}</p>
      <label>
        {t("account.displayName")}
        <input value={name} required maxLength={64} onChange={(e) => setName(e.target.value)} />
      </label>
      {error && <p className="error">{error}</p>}
      {saved && <p className="ok small">{t("account.saved")}</p>}
      <div className="actions">
        <button type="submit" disabled={busy || !name.trim() || name.trim() === me?.display_name}>
          {t("common.save")}
        </button>
      </div>
    </form>
  );
}

function Password() {
  const { t } = useTranslation();
  const api = useHomeApi();
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [confirm, setConfirm] = useState("");
  const [saved, setSaved] = useState(false);
  const { error, busy, run, setError } = useAction();

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    setSaved(false);
    if (next !== confirm) {
      setError(t("account.mismatch"));
      return;
    }
    void run(async () => {
      await changePassword(api, current, next);
      setCurrent("");
      setNext("");
      setConfirm("");
      setSaved(true);
    });
  };

  return (
    <form className="stack" onSubmit={onSubmit}>
      <label>
        {t("account.currentPassword")}
        <input type="password" required value={current} autoComplete="current-password" onChange={(e) => setCurrent(e.target.value)} />
      </label>
      <label>
        {t("account.newPassword")}
        <input type="password" required minLength={8} maxLength={256} value={next} autoComplete="new-password" onChange={(e) => setNext(e.target.value)} />
      </label>
      <label>
        {t("account.confirmPassword")}
        <input type="password" required value={confirm} autoComplete="new-password" onChange={(e) => setConfirm(e.target.value)} />
      </label>
      <p className="muted small">{t("account.passwordHint")}</p>
      {error && <p className="error">{error}</p>}
      {saved && <p className="ok small">{t("account.passwordChanged")}</p>}
      <div className="actions">
        <button type="submit" disabled={busy}>
          {t("account.changePassword")}
        </button>
      </div>
    </form>
  );
}

function MyReports() {
  const { t } = useTranslation();
  const api = useHomeApi();
  const [reports, setReports] = useState<Report[] | null>(null);
  const { error, run } = useAction();

  useEffect(() => {
    void run(async () => setReports(await myReports(api)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);

  if (error) return <p className="error">{error}</p>;
  if (reports === null) return <p className="muted">{t("common.loading")}</p>;
  return <ReportList reports={reports} />;
}

export function AccountModal({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const [tab, setTab] = useState<Tab>("profile");
  const tabs: Tab[] = ["profile", "password", "encryption", "reports"];
  return (
    <Modal title={t("account.title")} onClose={onClose} wide>
      <div className="tabs" role="tablist">
        {tabs.map((id) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={tab === id}
            className={tab === id ? "active" : ""}
            onClick={() => setTab(id)}
          >
            {t(`account.tabs.${id}`)}
          </button>
        ))}
      </div>
      <div className="stack">
        {tab === "profile" && <Profile />}
        {tab === "password" && <Password />}
        {tab === "encryption" && <EncryptionSettings />}
        {tab === "reports" && <MyReports />}
      </div>
    </Modal>
  );
}
