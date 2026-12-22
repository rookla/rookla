// Local persistence for end-to-end encryption: the device's MLS state,
// decrypted messages, sync cursors and the recovery key.
//
// Everything is stored in IndexedDB, encrypted with an AES-GCM key that
// is itself stored as a non-extractable CryptoKey: the raw key material
// never exists in JavaScript, so a copy of the database files alone does
// not reveal anything. Without IndexedDB (private mode, tests) a
// per-tab in-memory store is used.

const DB_NAME = "rookla-e2ee";
const STORE = "kv";
const WRAP_KEY = "wrap-key";

interface Sealed {
  iv: Uint8Array;
  data: ArrayBuffer;
}

interface Backend {
  get(key: string): Promise<unknown>;
  put(key: string, value: unknown): Promise<void>;
  delete(key: string): Promise<void>;
  /** Entries whose key starts with `prefix`. */
  prefix(prefix: string): Promise<[string, unknown][]>;
  /** Deletes entries whose key starts with `prefix`. */
  deletePrefix(prefix: string): Promise<void>;
}

class MemoryBackend implements Backend {
  private map = new Map<string, unknown>();
  get = async (key: string) => this.map.get(key);
  put = async (key: string, value: unknown) => void this.map.set(key, value);
  delete = async (key: string) => void this.map.delete(key);
  prefix = async (prefix: string) =>
    [...this.map.entries()].filter(([k]) => k.startsWith(prefix));
  deletePrefix = async (prefix: string) => {
    for (const k of [...this.map.keys()]) if (k.startsWith(prefix)) this.map.delete(k);
  };
}

function request<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

class IdbBackend implements Backend {
  constructor(private readonly db: IDBDatabase) {}

  private store(mode: IDBTransactionMode) {
    return this.db.transaction(STORE, mode).objectStore(STORE);
  }

  /** Resolves once the change is stored: a request that succeeded can still
   * be undone when its transaction fails (for example when the disk is full). */
  private change(run: (store: IDBObjectStore) => void): Promise<void> {
    return new Promise((resolve, reject) => {
      const tx = this.db.transaction(STORE, "readwrite");
      tx.oncomplete = () => resolve();
      tx.onabort = () => reject(tx.error ?? new DOMException("transaction aborted", "AbortError"));
      run(tx.objectStore(STORE));
    });
  }

  get = (key: string) => request(this.store("readonly").get(key));
  put = async (key: string, value: unknown) => this.change((s) => void s.put(value, key));
  delete = async (key: string) => this.change((s) => void s.delete(key));

  private range(prefix: string) {
    return IDBKeyRange.bound(prefix, `${prefix}￿`);
  }

  prefix = async (prefix: string): Promise<[string, unknown][]> => {
    const store = this.store("readonly");
    const range = this.range(prefix);
    const [keys, values] = await Promise.all([
      request(store.getAllKeys(range)),
      request(store.getAll(range)),
    ]);
    return keys.map((k, i) => [String(k), values[i]]);
  };

  deletePrefix = async (prefix: string) => this.change((s) => void s.delete(this.range(prefix)));
}

async function openBackend(): Promise<Backend> {
  if (typeof indexedDB === "undefined") return new MemoryBackend();
  try {
    const open = indexedDB.open(DB_NAME, 1);
    open.onupgradeneeded = () => open.result.createObjectStore(STORE);
    return new IdbBackend(await request(open));
  } catch {
    return new MemoryBackend();
  }
}

/** Encrypted key-value storage scoped to one account. */
export class SecureStore {
  private constructor(
    private readonly backend: Backend,
    private readonly key: CryptoKey,
    private readonly scope: string,
  ) {}

  static async open(account: string): Promise<SecureStore> {
    const backend = await openBackend();
    let key = (await backend.get(WRAP_KEY)) as CryptoKey | undefined;
    if (!key) {
      key = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, false, [
        "encrypt",
        "decrypt",
      ]);
      await backend.put(WRAP_KEY, key);
    }
    return new SecureStore(backend, key, `${account}:`);
  }

  private async seal(value: unknown): Promise<Sealed> {
    const iv = crypto.getRandomValues(new Uint8Array(12));
    const plain = value instanceof Uint8Array ? value : new TextEncoder().encode(JSON.stringify(value));
    const data = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, this.key, plain as BufferSource);
    return { iv, data };
  }

  private async open(sealed: Sealed): Promise<Uint8Array> {
    const plain = await crypto.subtle.decrypt({ name: "AES-GCM", iv: sealed.iv as BufferSource }, this.key, sealed.data);
    return new Uint8Array(plain);
  }

  async getBytes(name: string): Promise<Uint8Array | null> {
    const sealed = (await this.backend.get(this.scope + name)) as Sealed | undefined;
    return sealed ? this.open(sealed) : null;
  }

  async putBytes(name: string, bytes: Uint8Array): Promise<void> {
    await this.backend.put(this.scope + name, await this.seal(bytes));
  }

  async get<T>(name: string): Promise<T | null> {
    const bytes = await this.getBytes(name);
    return bytes ? (JSON.parse(new TextDecoder().decode(bytes)) as T) : null;
  }

  async put(name: string, value: unknown): Promise<void> {
    await this.backend.put(this.scope + name, await this.seal(value));
  }

  async delete(name: string): Promise<void> {
    await this.backend.delete(this.scope + name);
  }

  /** Values whose name starts with `prefix`, by name without the scope. */
  async list<T>(prefix: string): Promise<[string, T][]> {
    const rows = await this.backend.prefix(this.scope + prefix);
    const out: [string, T][] = [];
    for (const [k, v] of rows) {
      try {
        const bytes = await this.open(v as Sealed);
        out.push([k.slice(this.scope.length), JSON.parse(new TextDecoder().decode(bytes)) as T]);
      } catch {
        // Corrupt entry: skip it.
      }
    }
    return out;
  }

  /** Deletes everything stored for this account. */
  async wipe(): Promise<void> {
    await this.backend.deletePrefix(this.scope);
  }
}
