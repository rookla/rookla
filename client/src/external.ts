// Opening links outside the app: a new browser tab on the web, the system
// browser in the desktop app (the web view must not navigate away).

interface TauriInternals {
  invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
}

function tauri(): TauriInternals | null {
  const w = window as unknown as { __TAURI_INTERNALS__?: TauriInternals };
  return w.__TAURI_INTERNALS__ ?? null;
}

export function isDesktopApp(): boolean {
  return tauri() !== null;
}

/** Whether this is the Android app (a Tauri app on Android). */
export function isAndroidApp(): boolean {
  return tauri() !== null && /android/i.test(navigator.userAgent);
}

/** Opens an http(s) URL outside the app. */
export function openExternal(url: string): void {
  const app = tauri();
  if (app) {
    void app.invoke("plugin:opener|open_url", { url }).catch((err) => console.warn("[links] open failed", err));
    return;
  }
  window.open(url, "_blank", "noopener,noreferrer");
}
