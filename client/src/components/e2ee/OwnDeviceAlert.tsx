import { useTranslation } from "react-i18next";

import { acknowledgeDevice, removeOwnDevice, useE2ee } from "../../store/e2ee";
import { confirmDialog } from "../dialogs";
import { useAction } from "../useAction";

/**
 * Warns when a device was added to my account that none of my devices
 * acknowledged: either I signed in somewhere new, or someone (possibly the
 * home server itself) added a device that could read my encrypted chats.
 */
export function OwnDeviceAlert() {
  const { t, i18n } = useTranslation();
  const device = useE2ee((s) => s.ownUnknown[0]);
  const { error, busy, run } = useAction();
  if (!device) return null;
  const date = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "medium", timeStyle: "short" }).format(
    new Date(device.created_at),
  );

  const remove = () =>
    void run(async () => {
      const ok = await confirmDialog({
        title: t("e2ee.removeDevice"),
        message: t("ownDevice.removeConfirm", { name: device.name }),
        confirmLabel: t("e2ee.removeDevice"),
        danger: true,
      });
      if (ok) await removeOwnDevice(device);
    });

  return (
    <div className="own-device-alert" role="alert">
      <p>
        <strong>{t("ownDevice.title")}</strong> {t("ownDevice.text", { name: device.name, date })}
      </p>
      {error && <p className="error small">{error}</p>}
      <div className="actions">
        <button type="button" className="danger small" disabled={busy} onClick={remove}>
          {t("e2ee.removeDevice")}
        </button>
        <button type="button" className="small" disabled={busy} onClick={() => void run(() => acknowledgeDevice(device))}>
          {t("ownDevice.wasMe")}
        </button>
      </div>
    </div>
  );
}
