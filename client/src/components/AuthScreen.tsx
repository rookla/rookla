import { useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import { ApiError } from "../api/client";
import { useSession } from "../store/session";
import { errorText } from "./common";
import { isDesktopApp } from "../external";
import { useInviteLink } from "../store/inviteLinks";
import { LanguageSwitcher } from "./LanguageSwitcher";
import { OpenInApp } from "./modals/GuildModals";

const LAST_SERVER_KEY = "rookla.lastServer";

/**
 * The server to suggest: the last one used, else the server this page
 * came from (a self-hosted install serves the web client next to the
 * API), else nothing in the apps and a local server in development.
 */
function lastServer(): string {
  const app = "__TAURI_INTERNALS__" in window;
  const fallback = !import.meta.env.PROD
    ? "http://localhost:8080"
    : app || !/^https?:$/.test(window.location.protocol)
      ? ""
      : window.location.origin;
  try {
    return localStorage.getItem(LAST_SERVER_KEY) ?? fallback;
  } catch {
    return fallback;
  }
}

/** A query parameter of the page URL (invite and reset links). */
function urlParam(name: string): string {
  try {
    return new URLSearchParams(window.location.search).get(name)?.trim() ?? "";
  } catch {
    return "";
  }
}

/** Removes used invite or reset codes from the address bar and history. */
function clearUrlParams() {
  if (urlParam("invite") || urlParam("reset")) window.history.replaceState(null, "", window.location.pathname);
}

/**
 * Steps after the password: a two-factor code, or replacing a temporary
 * password an operator set. `reset` sets a new password with an operator's
 * reset link (`/?reset=<token>`).
 */
type Step = "credentials" | "two_factor" | "new_password" | "reset";

export function AuthScreen() {
  const { t } = useTranslation();
  const signIn = useSession((s) => s.signIn);
  const resetPassword = useSession((s) => s.resetPassword);
  const guildInvite = useInviteLink((s) => s.invite);
  const [invite, setInvite] = useState(() => urlParam("invite"));
  const [resetToken] = useState(() => urlParam("reset"));
  const [step, setStep] = useState<Step>(() => (resetToken ? "reset" : "credentials"));
  const [register, setRegister] = useState(() => invite !== "" && !resetToken);
  const [serverUrl, setServerUrl] = useState(lastServer);
  const [username, setUsername] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [newPassword, setNewPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const backToLogin = () => {
    clearUrlParams();
    setStep("credentials");
    setCode("");
    setNewPassword("");
    setConfirm("");
    setError(null);
  };

  async function logIn(user: string, pass: string, extra: { twoFactorCode?: string; newPassword?: string }) {
    try {
      await signIn({ serverUrl, username: user, password: pass, displayName, register, invite: invite.trim() || undefined, ...extra });
      clearUrlParams();
      try {
        localStorage.setItem(LAST_SERVER_KEY, serverUrl);
      } catch {
        // Not important.
      }
    } catch (err) {
      setBusy(false);
      if (err instanceof ApiError && err.code === "two_factor_required") {
        setStep("two_factor");
        return;
      }
      if (err instanceof ApiError && err.code === "password_change_required") {
        setStep("new_password");
        return;
      }
      if (err instanceof ApiError && err.code === "invalid_two_factor_code") setCode("");
      setError(err instanceof ApiError ? errorText(t, err) : t("auth.serverUnreachable"));
    }
  }

  async function onSubmit(e: FormEvent) {
    e.preventDefault();
    setError(null);
    if ((step === "new_password" || step === "reset") && newPassword !== confirm) {
      setError(t("account.mismatch"));
      return;
    }
    setBusy(true);
    if (step === "reset") {
      let name: string;
      try {
        name = await resetPassword(serverUrl, resetToken, newPassword);
      } catch (err) {
        setBusy(false);
        setError(err instanceof ApiError ? errorText(t, err) : t("auth.serverUnreachable"));
        return;
      }
      clearUrlParams();
      setUsername(name);
      setPassword(newPassword);
      setNewPassword("");
      setConfirm("");
      setStep("credentials");
      await logIn(name, newPassword, {});
      return;
    }
    await logIn(username.trim(), password, {
      twoFactorCode: step === "two_factor" ? code.trim() : undefined,
      newPassword: newPassword || undefined,
    });
  }

  const newPasswordFields = (
    <>
      <label>
        {t("account.newPassword")}
        <input
          required
          autoFocus
          type="password"
          value={newPassword}
          minLength={8}
          maxLength={256}
          onChange={(e) => setNewPassword(e.target.value)}
          autoComplete="new-password"
        />
      </label>
      <label>
        {t("account.confirmPassword")}
        <input required type="password" value={confirm} maxLength={256} onChange={(e) => setConfirm(e.target.value)} autoComplete="new-password" />
      </label>
    </>
  );

  return (
    <div className="auth-page">
      <div className="auth-top">
        <LanguageSwitcher />
      </div>
      <form className="card auth-card" onSubmit={onSubmit}>
        <h1>{t("app.name")}</h1>
        {step === "credentials" && <p className="muted">{t("app.tagline")}</p>}
        {step === "credentials" && guildInvite && (
          <div className="invite-preview">
            {t("auth.guildInvite")}
            {!isDesktopApp() && <OpenInApp invite={guildInvite} />}
          </div>
        )}
        {step === "two_factor" && <p className="muted">{t("auth.twoFactorHint")}</p>}
        {step === "new_password" && <p className="muted">{t("auth.newPasswordHint")}</p>}
        {step === "reset" && <p className="muted">{t("auth.resetHint")}</p>}

        {(step === "credentials" || step === "reset") && (
          <label>
            {t("auth.server")}
            <input
              required
              value={serverUrl}
              placeholder={t("auth.serverPlaceholder")}
              onChange={(e) => setServerUrl(e.target.value)}
              autoComplete="url"
            />
          </label>
        )}
        {step === "credentials" && (
          <>
            <label>
              {t("auth.username")}
              <input
                required
                value={username}
                onChange={(e) => setUsername(e.target.value.toLowerCase())}
                autoComplete="username"
                pattern="[a-z0-9._\-]{1,32}"
                title={t("auth.usernameHint")}
              />
            </label>
            {register && (
              <label>
                {t("auth.displayName")}
                <input value={displayName} maxLength={64} onChange={(e) => setDisplayName(e.target.value)} />
              </label>
            )}
            {register && (
              <label>
                {t("auth.invite")}
                <input value={invite} maxLength={64} onChange={(e) => setInvite(e.target.value)} autoComplete="off" />
                <span className="muted small">{t("auth.inviteHint")}</span>
              </label>
            )}
            <label>
              {t("auth.password")}
              <input
                required
                type="password"
                value={password}
                minLength={register ? 8 : undefined}
                maxLength={256}
                onChange={(e) => setPassword(e.target.value)}
                autoComplete={register ? "new-password" : "current-password"}
              />
            </label>
          </>
        )}
        {step === "two_factor" && (
          <label>
            {t("auth.twoFactorCode")}
            <input
              required
              autoFocus
              value={code}
              maxLength={64}
              onChange={(e) => setCode(e.target.value)}
              autoComplete="one-time-code"
              spellCheck={false}
            />
          </label>
        )}
        {(step === "new_password" || step === "reset") && newPasswordFields}

        {error && (
          <p role="alert" className="error">
            {error}
          </p>
        )}
        <button type="submit" disabled={busy}>
          {busy
            ? t("common.loading")
            : step === "two_factor"
              ? t("auth.verify")
              : step === "new_password" || step === "reset"
                ? t("auth.setPassword")
                : register
                  ? t("auth.register")
                  : t("auth.login")}
        </button>
        {step === "credentials" ? (
          <button type="button" className="link-button" onClick={() => setRegister(!register)}>
            {register ? t("auth.switchToLogin") : t("auth.switchToRegister")}
          </button>
        ) : (
          <button type="button" className="link-button" onClick={backToLogin}>
            {t("auth.backToLogin")}
          </button>
        )}
      </form>
    </div>
  );
}
