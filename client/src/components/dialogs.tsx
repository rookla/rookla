import { useTranslation } from "react-i18next";
import { create } from "zustand";

import { Modal } from "./common";

interface DialogRequest {
  title: string;
  message: string;
  /** Label of the confirm button; omitted for plain alerts. */
  confirmLabel?: string;
  danger?: boolean;
  resolve: (ok: boolean) => void;
}

const useDialogs = create<{ queue: DialogRequest[] }>(() => ({ queue: [] }));

function enqueue(req: Omit<DialogRequest, "resolve">): Promise<boolean> {
  return new Promise((resolve) => {
    useDialogs.setState((s) => ({ queue: [...s.queue, { ...req, resolve }] }));
  });
}

/** In-app replacement for `window.confirm`. Resolves true if confirmed. */
export function confirmDialog(opts: {
  title: string;
  message: string;
  confirmLabel: string;
  danger?: boolean;
}): Promise<boolean> {
  return enqueue(opts);
}

/** In-app replacement for `window.alert`. */
export async function alertDialog(title: string, message: string): Promise<void> {
  await enqueue({ title, message });
}

/** Renders the oldest pending dialog. Mount once at the app root. */
export function DialogHost() {
  const { t } = useTranslation();
  const current = useDialogs((s) => s.queue[0]);
  if (!current) return null;

  const finish = (ok: boolean) => {
    useDialogs.setState((s) => ({ queue: s.queue.slice(1) }));
    current.resolve(ok);
  };

  return (
    <Modal title={current.title} onClose={() => finish(false)}>
      <div className="stack">
        <p className="dialog-message">{current.message}</p>
        <div className="actions">
          {current.confirmLabel ? (
            <>
              <button type="button" className="secondary" onClick={() => finish(false)}>
                {t("common.cancel")}
              </button>
              <button
                type="button"
                className={current.danger ? "danger" : undefined}
                onClick={() => finish(true)}
              >
                {current.confirmLabel}
              </button>
            </>
          ) : (
            <button type="button" onClick={() => finish(true)}>
              {t("common.ok")}
            </button>
          )}
        </div>
      </div>
    </Modal>
  );
}
