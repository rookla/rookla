import { useEffect, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import type { ApiClient } from "../../api/client";
import {
  disableTwoFactor,
  enableTwoFactor,
  getAccount,
  regenerateRecoveryCodes,
  setupTwoFactor,
  type Account,
  type TwoFactorSetup,
} from "../../api/moderation";
import { Modal } from "../common";
import { QrCode } from "../e2ee/VerifyModal";
import { useAction } from "../useAction";

/** Shows fresh recovery codes once. */
function RecoveryCodesDisplay({ codes, onClose }: { codes: string[]; onClose: () => void }) {
  const { t } = useTranslation();
  const [saved, setSaved] = useState(false);
  const [copied, setCopied] = useState(false);
  return (
    <Modal title={t("twoFactor.codesTitle")} onClose={() => saved && onClose()}>
      <div className="stack">
        <p>{t("twoFactor.codesIntro")}</p>
        <code className="recovery-key recovery-codes" data-testid="recovery-codes">
          {codes.map((c) => (
            <span key={c}>{c}</span>
          ))}
        </code>
        <div className="actions start">
          <button
            type="button"
            className="secondary"
            onClick={() => void navigator.clipboard?.writeText(codes.join("\n")).then(() => setCopied(true))}
          >
            {copied ? t("e2ee.copied") : t("e2ee.copy")}
          </button>
        </div>
        <label className="check-row">
          <input type="checkbox" checked={saved} onChange={(e) => setSaved(e.target.checked)} />
          <span>{t("twoFactor.codesSaved")}</span>
        </label>
        <div className="actions">
          <button type="button" disabled={!saved} onClick={onClose}>
            {t("common.close")}
          </button>
        </div>
      </div>
    </Modal>
  );
}

/** Password plus code, for changes to an account with two-factor auth. */
function ConfirmFields({
  password,
  code,
  onPassword,
  onCode,
  codeHint,
}: {
  password: string;
  code: string;
  onPassword: (v: string) => void;
  onCode: (v: string) => void;
  codeHint: string;
}) {
  const { t } = useTranslation();
  return (
    <>
      <label>
        {t("account.currentPassword")}
        <input type="password" required value={password} autoComplete="current-password" onChange={(e) => onPassword(e.target.value)} />
      </label>
      <label>
        {t("auth.twoFactorCode")}
        <input required value={code} maxLength={64} autoComplete="one-time-code" spellCheck={false} onChange={(e) => onCode(e.target.value)} />
        <span className="muted small">{codeHint}</span>
      </label>
    </>
  );
}

/** Account settings: turn two-factor authentication (TOTP) on and off. */
export function TwoFactor({ api }: { api: ApiClient }) {
  const { t } = useTranslation();
  const [account, setAccount] = useState<Account | null>(null);
  const [setup, setSetup] = useState<TwoFactorSetup | null>(null);
  const [action, setAction] = useState<"disable" | "codes" | null>(null);
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [codes, setCodes] = useState<string[] | null>(null);
  const { error, busy, run } = useAction();

  const reload = async () => setAccount(await getAccount(api));
  useEffect(() => {
    void run(reload);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);

  const reset = () => {
    setSetup(null);
    setAction(null);
    setPassword("");
    setCode("");
  };

  const submit = (e: FormEvent) => {
    e.preventDefault();
    void run(async () => {
      if (setup) {
        setCodes((await enableTwoFactor(api, password, code.trim())).codes);
      } else if (action === "codes") {
        setCodes((await regenerateRecoveryCodes(api, password, code.trim())).codes);
      } else if (action === "disable") {
        await disableTwoFactor(api, password, code.trim());
      }
      reset();
      await reload();
    });
  };

  if (!account) return error ? <p className="error">{error}</p> : <p className="muted">{t("common.loading")}</p>;
  const enabled = account.two_factor ?? false;
  return (
    <div className="stack">
      <h3 className="section-title">{t("twoFactor.title")}</h3>
      <p className="muted small">{t("twoFactor.hint")}</p>
      {enabled ? (
        <p className="ok small">{t("twoFactor.enabled", { count: account.recovery_codes_left ?? 0 })}</p>
      ) : (
        !setup && <p className="small">{t("twoFactor.disabled")}</p>
      )}

      {setup && (
        <form className="stack" onSubmit={submit}>
          <p className="small">{t("twoFactor.scan")}</p>
          <QrCode text={setup.uri} label={t("twoFactor.qrLabel")} />
          <p className="muted small">{t("twoFactor.manual")}</p>
          <code className="recovery-key" data-testid="totp-secret">
            {setup.secret.replace(/(.{4})/g, "$1 ").trim()}
          </code>
          <ConfirmFields password={password} code={code} onPassword={setPassword} onCode={setCode} codeHint={t("twoFactor.enableCodeHint")} />
          <p className="muted small">{t("twoFactor.enableNote")}</p>
          {error && <p className="error">{error}</p>}
          <div className="actions">
            <button type="button" className="secondary" disabled={busy} onClick={reset}>
              {t("common.cancel")}
            </button>
            <button type="submit" disabled={busy}>
              {t("twoFactor.enable")}
            </button>
          </div>
        </form>
      )}

      {action && (
        <form className="stack" onSubmit={submit}>
          <ConfirmFields password={password} code={code} onPassword={setPassword} onCode={setCode} codeHint={t("twoFactor.codeHint")} />
          {error && <p className="error">{error}</p>}
          <div className="actions">
            <button type="button" className="secondary" disabled={busy} onClick={reset}>
              {t("common.cancel")}
            </button>
            <button type="submit" className={action === "disable" ? "danger" : undefined} disabled={busy}>
              {action === "disable" ? t("twoFactor.disable") : t("twoFactor.newCodes")}
            </button>
          </div>
        </form>
      )}

      {!setup && !action && (
        <>
          {error && <p className="error">{error}</p>}
          <div className="actions start">
            {enabled ? (
              <>
                <button type="button" className="secondary" onClick={() => setAction("codes")}>
                  {t("twoFactor.newCodes")}
                </button>
                <button type="button" className="danger" onClick={() => setAction("disable")}>
                  {t("twoFactor.disable")}
                </button>
              </>
            ) : (
              <button type="button" disabled={busy} onClick={() => void run(async () => setSetup(await setupTwoFactor(api)))}>
                {t("twoFactor.setUp")}
              </button>
            )}
          </div>
        </>
      )}
      {codes && <RecoveryCodesDisplay codes={codes} onClose={() => setCodes(null)} />}
    </div>
  );
}
