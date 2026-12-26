import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { verificationStatus } from "../../e2ee/safety";
import { keyOf, useChat, type ChannelEntry } from "../../store/chat";
import { channelDeviceList, useE2ee } from "../../store/e2ee";
import { Modal } from "../common";
import { useAction } from "../useAction";
import { VerifyModal } from "./VerifyModal";

type Devices = Awaited<ReturnType<typeof channelDeviceList>>;

/** Lists the devices that can read an encrypted channel, grouped by user. */
export function ChannelEncryptionModal({ channel, onClose }: { channel: ChannelEntry; onClose: () => void }) {
  const { t } = useTranslation();
  const mine = useE2ee((s) => s.device);
  const verified = useE2ee((s) => s.verified);
  const me = useChat((s) => s.me?.handle);
  const members = useChat((s) => (channel.guild_id ? s.members[keyOf(channel.server, channel.guild_id)] : undefined));
  const [devices, setDevices] = useState<Devices | null>(null);
  const [verifying, setVerifying] = useState<string | null>(null);
  const { error, run } = useAction();

  useEffect(() => {
    void run(async () => setDevices(await channelDeviceList(channel)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [channel.key]);

  const names = new Map(
    [...(channel.recipients ?? []), ...(members ?? []).map((m) => m.user)].map((u) => [u.handle, u.display_name]),
  );
  const nameOf = (handle: string) => names.get(handle) ?? handle;
  const byUser = new Map<string, Devices>();
  for (const d of devices ?? []) byUser.set(d.user, [...(byUser.get(d.user) ?? []), d]);
  // Me first, then others by name.
  const users = [...byUser.keys()].sort((a, b) =>
    a === me ? -1 : b === me ? 1 : nameOf(a).localeCompare(nameOf(b)),
  );

  return (
    <Modal title={t("e2ee.channelTitle")} onClose={onClose}>
      <div className="stack">
        <p className="small">{t("e2ee.channelIntro")}</p>
        {devices === null && !error && <p className="muted">{t("common.loading")}</p>}
        <ul className="device-list">
          {users.map((user) => {
            const list = byUser.get(user)!;
            const known = verified[user];
            const status = user === me ? null : verificationStatus(known, list.map((d) => d.signatureKey));
            return (
              <li key={user} className="device-user">
                <div className="device-user-head">
                  <strong>{nameOf(user)}</strong>
                  {status && <span className={`badge verify-badge ${status}`}>{t(`verify.badge.${status}`)}</span>}
                  {status && (
                    <button type="button" className="secondary small" onClick={() => setVerifying(user)}>
                      {status === "verified" ? t("verify.view") : t("verify.verify")}
                    </button>
                  )}
                </div>
                {list.map((d) => (
                  <div key={d.signatureKey} className="device-line">
                    <code className="small">{d.fingerprint}</code>
                    {d.fingerprint === mine?.fingerprint && <span className="muted small"> ({t("e2ee.thisDevice")})</span>}
                    {known && !known.includes(d.signatureKey) && <span className="badge warn">{t("verify.newDevice")}</span>}
                  </div>
                ))}
              </li>
            );
          })}
        </ul>
        <p className="muted small">{t("e2ee.verifyHint")}</p>
        {error && <p className="error">{error}</p>}
      </div>
      {verifying && (
        <VerifyModal channel={channel} handle={verifying} name={nameOf(verifying)} onClose={() => setVerifying(null)} />
      )}
    </Modal>
  );
}
