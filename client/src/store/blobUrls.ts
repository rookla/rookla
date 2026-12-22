// Object URLs of downloaded images and files. A URL keeps its bytes in
// memory until it is revoked, so those nothing on screen uses any more are
// dropped, oldest first, once they take up too much.

export interface Loaded<T> {
  value: T;
  /** Object URLs in `value`, revoked when it is dropped. */
  urls: string[];
  bytes: number;
}

interface Entry<T> {
  promise: Promise<T>;
  loaded: Loaded<T> | null;
  users: number;
}

export class BlobUrls<T> {
  /** In order of last use. */
  private readonly entries = new Map<string, Entry<T>>();

  constructor(private readonly maxIdleBytes: number) {}

  /** The value for `key`, loaded if needed and kept until [`release`]. */
  acquire(key: string, load: () => Promise<Loaded<T>>): Promise<T> {
    let entry = this.entries.get(key);
    if (entry) {
      this.entries.delete(key);
    } else {
      const created: Entry<T> = { loaded: null, users: 0, promise: undefined as unknown as Promise<T> };
      created.promise = load().then(
        (loaded) => {
          if (this.entries.get(key) === created) {
            created.loaded = loaded;
            this.trim();
          } else {
            // Cleared meanwhile (sign-out).
            revoke(loaded);
          }
          return loaded.value;
        },
        (err: unknown) => {
          // Not kept: the next one who needs it tries again.
          if (this.entries.get(key) === created) this.entries.delete(key);
          throw err;
        },
      );
      entry = created;
    }
    entry.users += 1;
    this.entries.set(key, entry);
    return entry.promise;
  }

  release(key: string): void {
    const entry = this.entries.get(key);
    // Gone after a failure or a clear.
    if (!entry || entry.users === 0) return;
    entry.users -= 1;
    this.trim();
  }

  /** The value if it is there already. */
  peek(key: string): T | undefined {
    return this.entries.get(key)?.loaded?.value;
  }

  clear(): void {
    const all = [...this.entries.values()];
    this.entries.clear();
    for (const { loaded } of all) if (loaded) revoke(loaded);
  }

  private trim() {
    const idle = [...this.entries].filter(([, e]) => e.users === 0 && e.loaded);
    let bytes = idle.reduce((sum, [, e]) => sum + e.loaded!.bytes, 0);
    for (const [key, entry] of idle) {
      if (bytes <= this.maxIdleBytes) return;
      bytes -= entry.loaded!.bytes;
      this.entries.delete(key);
      revoke(entry.loaded!);
    }
  }
}

function revoke(loaded: Loaded<unknown>) {
  for (const url of loaded.urls) URL.revokeObjectURL(url);
}
