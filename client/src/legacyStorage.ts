// The project used to be called "OpenCom". Moves values stored under the
// old `opencom.*` keys to `rookla.*` once, so sessions and settings
// survive the rename. Imported first in main.tsx, before anything reads
// the storage. (End-to-end encryption state is not migrated: its protocol
// constants changed with the rename, so devices register anew.)

const OLD = "opencom.";
const NEW = "rookla.";

try {
  for (const key of Object.keys(localStorage)) {
    if (!key.startsWith(OLD)) continue;
    const target = NEW + key.slice(OLD.length);
    const value = localStorage.getItem(key);
    if (value !== null && localStorage.getItem(target) === null) localStorage.setItem(target, value);
    localStorage.removeItem(key);
  }
} catch {
  // Storage unavailable: nothing to migrate.
}

export {};
