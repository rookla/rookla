import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import type { ApiClient } from "../../api/client";
import {
  createMemberInvite,
  deleteMemberInvite,
  myRegistrationInvites,
  type MyRegistrationInvites,
} from "../../api/moderation";
import { registrationInviteLink } from "../admin/RegistrationInvites";
import { Avatar } from "../common";
import { Icon } from "../icons";
import { useAction } from "../useAction";

const DAY = 24 * 60 * 60;
const EXPIRY = { day: DAY, week: 7 * DAY, month: 30 * DAY } as const;
type Expiry = keyof typeof EXPIRY;

/** Account tab: single-use invite links for people to join an invite-only server. */
export function MyInvites({ api }: { api: ApiClient }) {
  const { t, i18n } = useTranslation();
  const [data, setData] = useState<MyRegistrationInvites | null>(null);
  const [expiry, setExpiry] = useState<Expiry>("week");
  const [copied, setCopied] = useState<string | null>(null);
  const { error, busy, run } = useAction();
  const date = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "medium", timeStyle: "short" });

  useEffect(() => {
    void run(async () => setData(await myRegistrationInvites(api)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);

  if (data === null) return error ? <p className="error">{error}</p> : <p className="muted">{t("common.loading")}</p>;

  const full = data.invites.length >= data.max_open;
  const create = () =>
    void run(async () => {
      const invite = await createMemberInvite(api, EXPIRY[expiry]);
      setData((d) => d && { ...d, invites: [invite, ...d.invites] });
    });
  const remove = (code: string) =>
    void run(async () => {
      await deleteMemberInvite(api, code);
      setData((d) => d && { ...d, invites: d.invites.filter((x) => x.code !== code) });
    });
  const copy = (code: string) =>
    void navigator.clipboard?.writeText(registrationInviteLink(api.serverUrl, code)).then(() => setCopied(code));

  return (
    <div className="stack">
      <p className="muted small">{t("account.invites.hint")}</p>
      <div className="chips">
        <label>
          {t("admin.invites.expires")}{" "}
          <select value={expiry} onChange={(e) => setExpiry(e.target.value as Expiry)}>
            {(Object.keys(EXPIRY) as Expiry[]).map((k) => (
              <option key={k} value={k}>
                {t(`admin.invites.expiresIn_${k}`)}
              </option>
            ))}
          </select>
        </label>
        <button type="button" disabled={busy || full} onClick={create}>
          {t("account.invites.create")}
        </button>
        <span className="muted small">{t("account.invites.open", { count: data.invites.length, max: data.max_open })}</span>
      </div>
      {error && <p className="error">{error}</p>}
      {data.invites.length > 0 && (
        <ul className="member-admin">
          {data.invites.map((inv) => (
            <li key={inv.code}>
              <div className="member-admin-body">
                <code>{registrationInviteLink(api.serverUrl, inv.code)}</code>
                {inv.expires_at && (
                  <div className="muted small">{t("admin.invites.expiresAt", { date: date.format(new Date(inv.expires_at)) })}</div>
                )}
              </div>
              <button type="button" className="secondary" onClick={() => copy(inv.code)}>
                <Icon name={copied === inv.code ? "check" : "copy"} /> {copied === inv.code ? t("admin.invites.copied") : t("admin.invites.copy")}
              </button>
              <button type="button" className="danger" disabled={busy} onClick={() => remove(inv.code)}>
                {t("account.invites.withdraw")}
              </button>
            </li>
          ))}
        </ul>
      )}
      <h3>{t("account.invites.invited")}</h3>
      {data.invited.length === 0 ? (
        <p className="muted">{t("account.invites.noneInvited")}</p>
      ) : (
        <ul className="member-admin">
          {data.invited.map((user) => (
            <li key={user.id}>
              <Avatar name={user.display_name} user={user} size={32} />
              <div className="member-admin-body">
                <div className="user-name">
                  {user.display_name} <span className="muted small">{user.handle}</span>
                </div>
              </div>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
