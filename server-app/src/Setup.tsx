import { useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import { api, errorText, type AppInfo, type Federation, type Registration } from "./api";
import { Icon } from "./icons";

const TOTAL = 4;

/** First-run wizard: reachability, operator account, options. */
export function Setup({
  info,
  refresh,
  onBusy,
}: {
  info: AppInfo;
  refresh: () => Promise<void>;
  onBusy: (busy: boolean) => void;
}) {
  const { t } = useTranslation();
  const [step, setStep] = useState(0);
  const [mode, setMode] = useState<"internet" | "lan">("internet");
  const [domain, setDomain] = useState("");
  const [email, setEmail] = useState("");
  const [port, setPort] = useState("443");
  const [lanHost, setLanHost] = useState(info.lan_addresses[0] ?? "");
  const [admin, setAdmin] = useState("admin");
  const [password, setPassword] = useState("");
  const [password2, setPassword2] = useState("");
  const [registration, setRegistration] = useState<Registration>("invite");
  const [federation, setFederation] = useState<Federation>("open");
  const [voice, setVoice] = useState(info.status.voice_available);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const next = (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    if (step === 2 && password !== password2) {
      setError(t("setup.passwordMismatch"));
      return;
    }
    setStep(step + 1);
  };

  async function finish(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    onBusy(true);
    setError(null);
    try {
      await api.setup({
        mode,
        domain: mode === "internet" ? domain.trim() : undefined,
        acme_email: mode === "internet" ? email.trim() : undefined,
        lan_host: mode === "lan" ? lanHost.trim() : undefined,
        https_port: Number(port) || 443,
        admin: admin.trim(),
        password,
        registration,
        federation: mode === "internet" ? federation : undefined,
        voice,
      });
      onBusy(false);
      await refresh();
    } catch (err) {
      onBusy(false);
      setError(errorText(t, err));
      setBusy(false);
    }
  }

  async function restore() {
    setError(null);
    setBusy(true);
    try {
      await api.restoreBackup();
      await refresh();
    } catch (err) {
      setError(errorText(t, err));
    }
    setBusy(false);
  }

  const back = step > 0 && !busy && (
    <button type="button" className="secondary" onClick={() => setStep(step - 1)}>
      {t("common.back")}
    </button>
  );
  const progress = step > 0 && <p className="muted small">{t("setup.step", { step, total: TOTAL - 1 })}</p>;

  return (
    <div className="card setup">
      {step === 0 && (
        <div className="stack">
          <h2>{t("setup.welcomeTitle")}</h2>
          <p>{t("setup.welcomeText")}</p>
          <p className="note">{t("setup.online")}</p>
          <div className="row">
            <button type="button" onClick={() => setStep(1)}>
              {t("setup.start")}
            </button>
            <button type="button" className="link" disabled={busy} onClick={() => void restore()}>
              {t("setup.restore")}
            </button>
          </div>
        </div>
      )}

      {step === 1 && (
        <form className="stack" onSubmit={next}>
          {progress}
          <h2>{t("setup.reachTitle")}</h2>
          <label className="choice">
            <input type="radio" name="mode" checked={mode === "internet"} onChange={() => setMode("internet")} />
            <span>
              <strong>
                <Icon name="globe" /> {t("setup.internet")}
              </strong>
              <span className="muted small">{t("setup.internetHint")}</span>
            </span>
          </label>
          <label className="choice">
            <input type="radio" name="mode" checked={mode === "lan"} onChange={() => setMode("lan")} />
            <span>
              <strong>
                <Icon name="home" /> {t("setup.lan")}
              </strong>
              <span className="muted small">{t("setup.lanHint")}</span>
            </span>
          </label>
          {mode === "internet" ? (
            <>
              <label>
                {t("setup.domain")}
                <input
                  required
                  value={domain}
                  placeholder={t("setup.domainPlaceholder")}
                  pattern="([a-zA-Z0-9-]+\.)+[a-zA-Z0-9-]+"
                  onChange={(e) => setDomain(e.target.value)}
                />
                <span className="muted small">{t("setup.domainHint", { domain: domain.trim() || t("setup.domainPlaceholder") })}</span>
              </label>
              <label>
                {t("setup.email")}
                <input type="email" value={email} onChange={(e) => setEmail(e.target.value)} />
                <span className="muted small">{t("setup.emailHint")}</span>
              </label>
              <p className="note small">{t("setup.cgnat")}</p>
            </>
          ) : (
            <label>
              {t("setup.lanHost")}
              <input required list="lan-addresses" value={lanHost} onChange={(e) => setLanHost(e.target.value)} />
              <datalist id="lan-addresses">
                {info.lan_addresses.map((a) => (
                  <option key={a} value={a} />
                ))}
              </datalist>
              <span className="muted small">{t("setup.lanHostHint", { host: lanHost.trim() || "192.168.1.10" })}</span>
            </label>
          )}
          <details>
            <summary className="muted small">{t("setup.port")}</summary>
            <label>
              {t("setup.port")}
              <input value={port} inputMode="numeric" pattern="\d{1,5}" onChange={(e) => setPort(e.target.value)} />
              <span className="muted small">{t("setup.portHint")}</span>
            </label>
          </details>
          <div className="row">
            {back}
            <button type="submit">{t("common.next")}</button>
          </div>
        </form>
      )}

      {step === 2 && (
        <form className="stack" onSubmit={next}>
          {progress}
          <h2>{t("setup.adminTitle")}</h2>
          <p className="muted">{t("setup.adminText")}</p>
          <label>
            {t("setup.username")}
            <input
              required
              value={admin}
              autoComplete="username"
              pattern="[a-z0-9._\-]{1,32}"
              title={t("setup.usernameHint")}
              onChange={(e) => setAdmin(e.target.value.toLowerCase())}
            />
          </label>
          <label>
            {t("setup.password")}
            <input
              required
              type="password"
              minLength={8}
              maxLength={256}
              autoComplete="new-password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
            />
          </label>
          <label>
            {t("setup.passwordRepeat")}
            <input
              required
              type="password"
              minLength={8}
              maxLength={256}
              autoComplete="new-password"
              value={password2}
              onChange={(e) => setPassword2(e.target.value)}
            />
          </label>
          {error && <p className="error">{error}</p>}
          <div className="row">
            {back}
            <button type="submit">{t("common.next")}</button>
          </div>
        </form>
      )}

      {step === 3 && (
        <form className="stack" onSubmit={finish}>
          {progress}
          <h2>{t("setup.optionsTitle")}</h2>
          <fieldset>
            <legend>{t("setup.registration")}</legend>
            {(["invite", "open", "closed"] as const).map((r) => (
              <label key={r} className="inline">
                <input type="radio" name="registration" checked={registration === r} onChange={() => setRegistration(r)} />
                {t(`setup.registration_${r}`)}
              </label>
            ))}
          </fieldset>
          {mode === "internet" && (
            <fieldset>
              <legend>{t("federation.title")}</legend>
              {(["open", "closed"] as const).map((f) => (
                <label key={f} className="inline">
                  <input type="radio" name="federation" checked={federation === f} onChange={() => setFederation(f)} />
                  {t(`federation.mode_${f}`)}
                </label>
              ))}
              <p className="muted small">{t("federation.setupHint")}</p>
            </fieldset>
          )}
          <label className="inline">
            <input
              type="checkbox"
              checked={voice}
              disabled={!info.status.voice_available}
              onChange={(e) => setVoice(e.target.checked)}
            />
            {t("setup.voice")}
          </label>
          {!info.status.voice_available && <p className="muted small">{t("setup.voiceUnavailable")}</p>}
          {busy && <p className="note">{t("setup.starting")}</p>}
          {error && <p className="error">{error}</p>}
          <div className="row">
            {back}
            <button type="submit" disabled={busy}>
              <Icon name="play" /> {busy ? t("common.working") : t("setup.finish")}
            </button>
          </div>
        </form>
      )}

      {step === 0 && error && <p className="error">{error}</p>}
    </div>
  );
}
