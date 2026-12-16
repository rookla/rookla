import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import {
  createRegistrationInvite,
  deleteRegistrationInvite,
  registrationInvites,
  type RegistrationInvite,
} from "../../api/moderation";
import { useApi } from "../../store/session";
import { Icon } from "../icons";
import { InviteTree, MemberInviteSettingsForm } from "./InviteTree";
import { useAction } from "../useAction";

const DAY = 24 * 60 * 60;
const EXPIRY = { day: DAY, week: 7 * DAY, month: 30 * DAY, never: null } as const;
type Expiry = keyof typeof EXPIRY;
const USES = [1, 5, 25, 0] as const;

/** The link that opens the web client's registration with the code. */
export function registrationInviteLink(serverUrl: string, code: string): string {
  return `${serverUrl.replace(/\/+$/, "")}/?invite=${encodeURIComponent(code)}`;
}

/** Operator tab: invite links for invite-only registration. */
export function RegistrationInvites() {
  const { t, i18n } = useTranslation();
  const api = useApi();
  const [invites, setInvites] = useState<RegistrationInvite[] | null>(null);
  const [uses, setUses] = useState<number>(1);
  const [expiry, setExpiry] = useState<Expiry>("week");
  const [copied, setCopied] = useState<string | null>(null);
  const { error, busy, run } = useAction();
  const date = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "medium", timeStyle: "short" });

  useEffect(() => {
    void run(async () => setInvites(await registrationInvites(api)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);

  const create = () =>
    void run(async () => {
      const invite = await createRegistrationInvite(api, uses || null, EXPIRY[expiry]);
      setInvites((list) => [invite, ...(list ?? [])]);
    });

  const copy = (code: string) =>
    void navigator.clipboard?.writeText(registrationInviteLink(api.serverUrl, code)).then(() => setCopied(code));

  return (
    <div className="stack">
      <MemberInviteSettingsForm />
      <h3>{t("admin.invites.title")}</h3>
      <p className="muted small">{t("admin.invites.hint")}</p>
      <div className="chips">
        <label>
          {t("admin.invites.maxUses")}{" "}
          <select value={uses} onChange={(e) => setUses(Number(e.target.value))}>
            {USES.map((n) => (
              <option key={n} value={n}>
                {n === 0 ? t("admin.invites.unlimited") : t("admin.invites.uses", { count: n })}
              </option>
            ))}
          </select>
        </label>
        <label>
          {t("admin.invites.expires")}{" "}
          <select value={expiry} onChange={(e) => setExpiry(e.target.value as Expiry)}>
            {(Object.keys(EXPIRY) as Expiry[]).map((k) => (
              <option key={k} value={k}>
                {k === "never" ? t("admin.invites.never") : t(`admin.invites.expiresIn_${k}`)}
              </option>
            ))}
          </select>
        </label>
        <button type="button" disabled={busy} onClick={create}>
          {t("admin.invites.create")}
        </button>
      </div>
      {error && <p className="error">{error}</p>}
      {invites === null ? (
        <p className="muted">{t("common.loading")}</p>
      ) : invites.length === 0 ? (
        <p className="muted">{t("admin.invites.none")}</p>
      ) : (
        <ul className="member-admin">
          {invites.map((inv) => (
            <li key={inv.code}>
              <div className="member-admin-body">
                <code>{registrationInviteLink(api.serverUrl, inv.code)}</code>
                <div className="muted small">
                  {inv.max_uses === null
                    ? t("admin.invites.usedUnlimited", { uses: inv.uses })
                    : t("admin.invites.used", { uses: inv.uses, max: inv.max_uses })}
                  {inv.expires_at && ` · ${t("admin.invites.expiresAt", { date: date.format(new Date(inv.expires_at)) })}`}
                  {inv.created_by && ` · ${t(inv.by_member ? "admin.invites.byMember" : "admin.invites.by", { name: inv.created_by.display_name })}`}
                </div>
              </div>
              <button type="button" className="secondary" onClick={() => copy(inv.code)}>
                <Icon name={copied === inv.code ? "check" : "copy"} /> {copied === inv.code ? t("admin.invites.copied") : t("admin.invites.copy")}
              </button>
              <button
                type="button"
                className="danger"
                disabled={busy}
                onClick={() =>
                  void run(async () => {
                    await deleteRegistrationInvite(api, inv.code);
                    setInvites((list) => (list ?? []).filter((x) => x.code !== inv.code));
                  })
                }
              >
                {t("admin.invites.delete")}
              </button>
            </li>
          ))}
        </ul>
      )}
      <InviteTree />
    </div>
  );
}
