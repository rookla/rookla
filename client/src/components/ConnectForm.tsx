import { useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import { fetchWellKnown, type WellKnown } from "../api/discovery";

type Status =
  | { kind: "idle" }
  | { kind: "checking" }
  | { kind: "ok"; server: WellKnown }
  | { kind: "error" };

export function ConnectForm() {
  const { t } = useTranslation();
  const [url, setUrl] = useState("http://localhost:8080");
  const [status, setStatus] = useState<Status>({ kind: "idle" });

  async function onSubmit(e: FormEvent) {
    e.preventDefault();
    setStatus({ kind: "checking" });
    try {
      setStatus({ kind: "ok", server: await fetchWellKnown(url) });
    } catch {
      setStatus({ kind: "error" });
    }
  }

  return (
    <form className="card" onSubmit={onSubmit}>
      <h2>{t("connect.title")}</h2>
      <label>
        {t("connect.serverUrl")}
        <input
          type="url"
          required
          value={url}
          placeholder={t("connect.placeholder")}
          onChange={(e) => setUrl(e.target.value)}
        />
      </label>
      <button type="submit" disabled={status.kind === "checking"}>
        {t("connect.submit")}
      </button>
      <p role="status" className={`status status-${status.kind}`}>
        {status.kind === "checking" && t("connect.checking")}
        {status.kind === "ok" &&
          t("connect.success", {
            name: status.server.server_name,
            version: status.server.protocol_version,
          })}
        {status.kind === "error" && t("connect.error")}
      </p>
    </form>
  );
}
