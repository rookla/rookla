import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { useSession } from "../../store/session";

/** The server's `/health` URL, which sits next to its `/api/v0` base. */
export function healthUrl(apiBaseUrl: string): string | null {
  const root = apiBaseUrl.replace(/\/api\/v0\/?$/, "");
  return root === apiBaseUrl ? null : `${root}/health`;
}

/** Fetches the version a server reports; null if it can't be read. */
export async function serverVersion(apiBaseUrl: string, signal?: AbortSignal): Promise<string | null> {
  const url = healthUrl(apiBaseUrl);
  if (!url) return null;
  try {
    const res = await fetch(url, { signal });
    if (!res.ok) return null;
    const body = (await res.json()) as { version?: unknown };
    return typeof body.version === "string" ? body.version : null;
  } catch {
    return null;
  }
}

/** The app's version and the home server's, for the settings sidebar. */
export function VersionInfo() {
  const { t } = useTranslation();
  const api = useSession((s) => s.api);
  const [server, setServer] = useState<string | null>(null);

  useEffect(() => {
    if (!api) return;
    const abort = new AbortController();
    void serverVersion(api.apiBaseUrl, abort.signal).then((v) => {
      if (!abort.signal.aborted) setServer(v);
    });
    return () => abort.abort();
  }, [api]);

  return (
    <p className="settings-version">
      {t("account.appVersion", { version: __APP_VERSION__ })}
      {api && server && (
        <>
          <br />
          {t("account.serverVersion", { server: api.serverName, version: server })}
        </>
      )}
    </p>
  );
}
