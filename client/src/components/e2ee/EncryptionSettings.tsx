import { useEffect, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import { deleteDevice, listDevices } from "../../api/e2ee";
import type { Device } from "../../api/types";
import {
  currentRecoveryKey,
  disableBackup,
  enterRecoveryKey,
  setupBackup,
  useE2ee,
} from "../../store/e2ee";
import { useSession } from "../../store/session";
import { Modal } from "../common";
import { confirmDialog } from "../dialogs";
import { useAction } from "../useAction";

/** Shows a freshly generated (or the current) recovery key once. */
function RecoveryKeyDisplay({ recoveryKey, onClose }: { recoveryKey: string; onClose: () => void }) {
  const { t } = useTranslation();
  const [saved, setSaved] = useState(false);
  const [copied, setCopied] = useState(false);
  return (
    <Modal title={t("e2ee.recoveryKeyTitle")} onClose={() => saved && onClose()}>
      <div className="stack">
        <p>{t("e2ee.recoveryKeyIntro")}</p>
        <code className="recovery-key" data-testid="recovery-key">
          {recoveryKey}
        </code>
        <div className="actions start">
          <button
            type="button"
            className="secondary"
            onClick={() => {
              void navigator.clipboard?.writeText(recoveryKey).then(() => setCopied(true));
            }}
          >
            {copied ? t("e2ee.copied") : t("e2ee.copy")}
          </button>
        </div>
        <label className="check-row">
          <input type="checkbox" checked={saved} onChange={(e) => setSaved(e.target.checked)} />
          <span>{t("e2ee.recoveryKeySaved")}</span>
        </label>
        <div className="actions">
          <button type="button" disabled={!saved} onClick={onClose}>
            {t("common.close")}
          </button>
        </div>
      </div>
    </Modal>
  );
}

/** Asks for the recovery key to unlock an existing backup on this device. */
export function RecoveryKeyForm({ onDone }: { onDone?: () => void }) {
  const { t } = useTranslation();
  const [input, setInput] = useState("");
  const { error, busy, run, setError } = useAction();
  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    void run(async () => {
      if (await enterRecoveryKey(input)) {
        setInput("");
        onDone?.();
      } else {
        setError(t("e2ee.wrongRecoveryKey"));
      }
    });
  };
  return (
    <form className="stack" onSubmit={onSubmit}>
      <label>
        {t("e2ee.recoveryKey")}
        <input
          value={input}
          autoComplete="off"
          spellCheck={false}
          placeholder="XXXX-XXXX-…"
          onChange={(e) => setInput(e.target.value)}
        />
      </label>
      {error && <p className="error">{error}</p>}
      <div className="actions">
        <button type="submit" disabled={busy || !input.trim()}>
          {t("e2ee.unlock")}
        </button>
      </div>
    </form>
  );
}

export function RecoveryKeyModal({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  return (
    <Modal title={t("e2ee.enterRecoveryKey")} onClose={onClose}>
      <div className="stack">
        <p className="muted small">{t("e2ee.enterRecoveryKeyHint")}</p>
        <RecoveryKeyForm onDone={onClose} />
      </div>
    </Modal>
  );
}

function Backup() {
  const { t } = useTranslation();
  const backup = useE2ee((s) => s.backup);
  const [shown, setShown] = useState<string | null>(null);
  const { error, busy, run } = useAction();

  const create = (replace: boolean) =>
    void run(async () => {
      if (replace) {
        const ok = await confirmDialog({
          title: t("e2ee.resetBackup"),
          message: t("e2ee.resetBackupConfirm"),
          confirmLabel: t("e2ee.resetBackup"),
          danger: true,
        });
        if (!ok) return;
      }
      setShown(await setupBackup(replace));
    });

  const remove = () =>
    void run(async () => {
      const ok = await confirmDialog({
        title: t("e2ee.disableBackup"),
        message: t("e2ee.disableBackupConfirm"),
        confirmLabel: t("e2ee.disableBackup"),
        danger: true,
      });
      if (ok) await disableBackup();
    });

  return (
    <section className="stack">
      <h3>{t("e2ee.backupTitle")}</h3>
      <p className="muted small">{t("e2ee.backupIntro")}</p>
      {!backup.info && (
        <div className="actions start">
          <button type="button" disabled={busy} onClick={() => create(false)}>
            {t("e2ee.setupBackup")}
          </button>
        </div>
      )}
      {backup.info && !backup.hasKey && (
        <>
          <p className="warning small">{t("e2ee.backupLocked")}</p>
          <RecoveryKeyForm />
          <div className="actions start">
            <button type="button" className="secondary" disabled={busy} onClick={() => create(true)}>
              {t("e2ee.resetBackup")}
            </button>
          </div>
        </>
      )}
      {backup.info && backup.hasKey && (
        <>
          {backup.full ? (
            <p className="warning small">{t("e2ee.backupFull")}</p>
          ) : (
            <p className="ok small">{t("e2ee.backupActive")}</p>
          )}
          <div className="actions start">
            <button type="button" className="secondary" onClick={() => void currentRecoveryKey().then(setShown)}>
              {t("e2ee.showRecoveryKey")}
            </button>
            <button type="button" className="secondary" disabled={busy} onClick={() => create(true)}>
              {t("e2ee.resetBackup")}
            </button>
            <button type="button" className="danger" disabled={busy} onClick={remove}>
              {t("e2ee.disableBackup")}
            </button>
          </div>
        </>
      )}
      {error && <p className="error">{error}</p>}
      {shown && <RecoveryKeyDisplay recoveryKey={shown} onClose={() => setShown(null)} />}
    </section>
  );
}

function Devices() {
  const { t, i18n } = useTranslation();
  const api = useSession((s) => s.api);
  const current = useE2ee((s) => s.device);
  const unknown = useE2ee((s) => s.ownUnknown);
  const [devices, setDevices] = useState<Device[] | null>(null);
  const { error, run } = useAction();
  const fmt = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "medium" });

  useEffect(() => {
    if (!api) return;
    void run(async () => setDevices(await listDevices(api)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);

  const remove = (device: Device) =>
    void run(async () => {
      const ok = await confirmDialog({
        title: t("e2ee.removeDevice"),
        message: t("e2ee.removeDeviceConfirm", { name: device.name }),
        confirmLabel: t("e2ee.removeDevice"),
        danger: true,
      });
      if (!ok || !api) return;
      await deleteDevice(api, device.id);
      setDevices(await listDevices(api));
    });

  return (
    <section className="stack">
      <h3>{t("e2ee.devicesTitle")}</h3>
      {current && (
        <p className="small">
          {t("e2ee.thisDeviceLabel")}: <strong>{current.name}</strong>
          <br />
          <span className="muted">{t("e2ee.fingerprint")}: </span>
          <code>{current.fingerprint}</code>
        </p>
      )}
      {devices === null && !error && <p className="muted">{t("common.loading")}</p>}
      <ul className="device-list">
        {devices?.map((d) => (
          <li key={d.id}>
            <span>
              {d.name}
              {d.id === current?.id && <span className="muted small"> ({t("e2ee.thisDevice")})</span>}
              {unknown.some((u) => u.id === d.id) && <span className="badge warn">{t("verify.newDevice")}</span>}
              <br />
              <span className="muted small">{t("e2ee.added", { date: fmt.format(new Date(d.created_at)) })}</span>
            </span>
            {d.id !== current?.id && (
              <button type="button" className="secondary small" onClick={() => remove(d)}>
                {t("e2ee.removeDevice")}
              </button>
            )}
          </li>
        ))}
      </ul>
      <p className="muted small">{t("e2ee.devicesHint")}</p>
      {error && <p className="error">{error}</p>}
    </section>
  );
}

export function EncryptionSettings() {
  const { t } = useTranslation();
  const status = useE2ee((s) => s.status);
  const e2eeError = useE2ee((s) => s.error);
  if (status === "locked") return <p className="muted">{t("e2ee.lockedTab")}</p>;
  if (status === "unsupported") return <p className="error">{t("e2ee.unsupported")}</p>;
  if (status === "error" && e2eeError === "storage_unavailable") return <p className="error">{t("e2ee.noStorage")}</p>;
  if (status === "error") return <p className="error">{t("e2ee.startFailed", { error: e2eeError })}</p>;
  if (status !== "ready") return <p className="muted">{t("common.loading")}</p>;
  return (
    <div className="stack">
      <p className="muted small">{t("e2ee.intro")}</p>
      <Devices />
      <Backup />
    </div>
  );
}
