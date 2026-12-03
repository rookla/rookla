import { useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import { ApiError } from "../api/client";
import { useSession } from "../store/session";
import { errorText } from "./common";
import { LanguageSwitcher } from "./LanguageSwitcher";

const LAST_SERVER_KEY = "rookla.lastServer";

/**
 * The server to suggest: the last one used, else the server this page
 * came from (a self-hosted install serves the web client next to the
 * API), else a local development server.
 */
function lastServer(): string {
  const fallback =
    import.meta.env.PROD && /^https?:$/.test(window.location.protocol) && !("__TAURI_INTERNALS__" in window)
      ? window.location.origin
      : "http://localhost:8080";
  try {
    return localStorage.getItem(LAST_SERVER_KEY) ?? fallback;
  } catch {
    return fallback;
  }
}

/** A registration invite from an invite link (`/?invite=<code>`). */
function inviteFromUrl(): string {
  try {
    return new URLSearchParams(window.location.search).get("invite")?.trim() ?? "";
  } catch {
    return "";
  }
}

export function AuthScreen() {
  const { t } = useTranslation();
  const signIn = useSession((s) => s.signIn);
  const [invite, setInvite] = useState(inviteFromUrl);
  const [register, setRegister] = useState(() => invite !== "");
  const [serverUrl, setServerUrl] = useState(lastServer);
  const [username, setUsername] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function onSubmit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await signIn({ serverUrl, username: username.trim(), password, displayName, register, invite: invite.trim() || undefined });
      if (inviteFromUrl()) {
        // Don't keep the used invite in the address bar or history.
        window.history.replaceState(null, "", window.location.pathname);
      }
      try {
        localStorage.setItem(LAST_SERVER_KEY, serverUrl);
      } catch {
        // Not important.
      }
    } catch (err) {
      setError(err instanceof ApiError ? errorText(t, err) : t("auth.serverUnreachable"));
      setBusy(false);
    }
  }

  return (
    <div className="auth-page">
      <div className="auth-top">
        <LanguageSwitcher />
      </div>
      <form className="card auth-card" onSubmit={onSubmit}>
        <h1>{t("app.name")}</h1>
        <p className="muted">{t("app.tagline")}</p>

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

        {error && (
          <p role="alert" className="error">
            {error}
          </p>
        )}
        <button type="submit" disabled={busy}>
          {busy ? t("common.loading") : register ? t("auth.register") : t("auth.login")}
        </button>
        <button type="button" className="link-button" onClick={() => setRegister(!register)}>
          {register ? t("auth.switchToLogin") : t("auth.switchToRegister")}
        </button>
      </form>
    </div>
  );
}
