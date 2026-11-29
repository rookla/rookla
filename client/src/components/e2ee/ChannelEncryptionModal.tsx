import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import type { ChannelEntry } from "../../store/chat";
import { channelDeviceList, useE2ee } from "../../store/e2ee";
import { Modal } from "../common";
import { useAction } from "../useAction";

/** Lists the devices that can read an encrypted DM, with fingerprints. */
export function ChannelEncryptionModal({ channel, onClose }: { channel: ChannelEntry; onClose: () => void }) {
  const { t } = useTranslation();
  const mine = useE2ee((s) => s.device);
  const [devices, setDevices] = useState<Awaited<ReturnType<typeof channelDeviceList>> | null>(null);
  const { error, run } = useAction();

  useEffect(() => {
    void run(async () => setDevices(await channelDeviceList(channel)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [channel.key]);

  const names = new Map((channel.recipients ?? []).map((u) => [u.handle, u.display_name]));
  return (
    <Modal title={t("e2ee.channelTitle")} onClose={onClose}>
      <div className="stack">
        <p className="small">{t("e2ee.channelIntro")}</p>
        {devices === null && !error && <p className="muted">{t("common.loading")}</p>}
        <ul className="device-list">
          {devices?.map((d) => (
            <li key={`${d.user}/${d.device_id}`}>
              <span>
                <strong>{names.get(d.user) ?? d.user}</strong>
                {d.fingerprint === mine?.fingerprint && <span className="muted small"> ({t("e2ee.thisDevice")})</span>}
                <br />
                <code className="small">{d.fingerprint}</code>
              </span>
            </li>
          ))}
        </ul>
        <p className="muted small">{t("e2ee.verifyHint")}</p>
        {error && <p className="error">{error}</p>}
      </div>
    </Modal>
  );
}
