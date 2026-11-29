import { useState } from "react";
import { useTranslation } from "react-i18next";

import { errorText } from "./common";

/** Runs async UI actions with a busy flag and a translated error message. */
export function useAction() {
  const { t } = useTranslation();
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function run(fn: () => Promise<void>): Promise<boolean> {
    setBusy(true);
    setError(null);
    try {
      await fn();
      return true;
    } catch (err) {
      setError(errorText(t, err));
      return false;
    } finally {
      setBusy(false);
    }
  }

  return { error, busy, run, setError };
}
