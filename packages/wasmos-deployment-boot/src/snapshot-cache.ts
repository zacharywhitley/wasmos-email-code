/**
 * D4 per-machine snapshot cache — symmetric with the Rust
 * `wasmos-snapshot-cache` crate.
 *
 * Stores what the delivery layer computed on first boot so
 * subsequent boots skip parse, walk, and signature verification.
 * Does NOT store artifact bytes — those are in the CAS cache
 * (Cache Storage / IndexedDB via the SW), already indexed by
 * digest.
 *
 * ## Storage
 *
 * IndexedDB under the current origin. Per-origin storage
 * partitioning is a feature here, not a limitation: an origin's
 * snapshots stay local to the origin, matching the trust story
 * ("the deployment signer we trust for `origin.example.com` is
 * not the deployment signer we trust for `unrelated.example.com`").
 *
 * ## Cache key
 *
 * SHA-256 of the manifest bytes exactly as delivered. (Rust uses
 * blake3; JS uses sha256 because SubtleCrypto has native sha256
 * and blake3 requires shipping a WebAssembly hasher we haven't
 * built yet — see digest.ts. The two sides never share a snapshot
 * store, so the key algo difference is safe.)
 *
 * ## Failure model
 *
 * Miss on I/O errors — the snapshot cache is an accelerator, not
 * a source of truth. Callers rebuild on miss. `get` that fails
 * mid-read returns null and logs (once we have diagnostics),
 * rather than throwing; callers should never crash because of a
 * snapshot-cache glitch.
 */

const DB_NAME = "wasmos-snapshots";
const DB_VERSION = 1;
const STORE_NAME = "snapshots";
const SCHEMA_VERSION = 1;

export interface Snapshot {
  readonly schemaVersion: number;
  /** Manifest bytes exactly as fetched. */
  readonly manifestBytes: Uint8Array;
  /** Verified signer kid, or null when unsigned was allowed. */
  readonly verifiedKid: string | null;
  /** Digest closure in resolver-walk order. */
  readonly digestClosure: readonly string[];
  /**
   * Extension slots for higher layers. Same shape as the Rust
   * struct's `extensions: BTreeMap<String, Vec<u8>>`. Keys are
   * namespaced (`"resolver:v1"`, `"wizer:wasmos-init:v1"`).
   */
  readonly extensions: ReadonlyMap<string, Uint8Array>;
}

export interface SnapshotStore {
  get(key: string): Promise<Snapshot | null>;
  put(key: string, snapshot: Snapshot): Promise<void>;
  delete(key: string): Promise<void>;
}

/** Compute the snapshot key from manifest bytes (sha256, hex). */
export async function snapshotKey(
  manifestBytes: Uint8Array | ArrayBuffer,
): Promise<string> {
  // Copy into a fresh Uint8Array to satisfy the `BufferSource`
  // position on `crypto.subtle.digest` under TS 5.7+, where
  // `Uint8Array.prototype.buffer` is typed as `ArrayBufferLike`
  // (potentially `SharedArrayBuffer`).
  const view = manifestBytes instanceof Uint8Array
    ? new Uint8Array(manifestBytes)
    : new Uint8Array(manifestBytes);
  const hash = await crypto.subtle.digest("SHA-256", view);
  let hex = "";
  for (const b of new Uint8Array(hash)) {
    hex += b.toString(16).padStart(2, "0");
  }
  return hex;
}

/**
 * In-process store. Useful for tests, workerd, and any embedder
 * where IndexedDB is unavailable or undesirable.
 */
export class MemorySnapshotStore implements SnapshotStore {
  readonly #entries = new Map<string, Snapshot>();

  async get(key: string): Promise<Snapshot | null> {
    const s = this.#entries.get(key);
    return s ? cloneSnapshot(s) : null;
  }

  async put(key: string, snapshot: Snapshot): Promise<void> {
    this.#entries.set(key, cloneSnapshot(snapshot));
  }

  async delete(key: string): Promise<void> {
    this.#entries.delete(key);
  }
}

/**
 * IndexedDB-backed store. Per-origin per-browser-profile per
 * storage-partition.
 *
 * Storage-quota eviction is transparent — an evicted snapshot
 * surfaces as a miss on the next `get`. The caller's rebuild path
 * runs. No re-population strategy at D4; delivery-layer bytes are
 * cheap to regenerate.
 */
export class IndexedDbSnapshotStore implements SnapshotStore {
  #dbPromise: Promise<IDBDatabase> | null = null;

  async #db(): Promise<IDBDatabase> {
    if (!this.#dbPromise) {
      this.#dbPromise = openDb();
    }
    return this.#dbPromise;
  }

  async get(key: string): Promise<Snapshot | null> {
    try {
      const db = await this.#db();
      return await new Promise<Snapshot | null>((resolve, reject) => {
        const tx = db.transaction(STORE_NAME, "readonly");
        const store = tx.objectStore(STORE_NAME);
        const req = store.get(key);
        req.onsuccess = () => {
          const record = req.result as StoredRecord | undefined;
          if (!record || record.schemaVersion !== SCHEMA_VERSION) {
            resolve(null);
            return;
          }
          resolve(recordToSnapshot(record));
        };
        req.onerror = () => reject(req.error ?? new Error("indexeddb get failed"));
      });
    } catch {
      // Treat every I/O failure as a miss — the cache is an
      // accelerator, not truth.
      return null;
    }
  }

  async put(key: string, snapshot: Snapshot): Promise<void> {
    try {
      const db = await this.#db();
      await new Promise<void>((resolve, reject) => {
        const tx = db.transaction(STORE_NAME, "readwrite");
        const store = tx.objectStore(STORE_NAME);
        const req = store.put(snapshotToRecord(snapshot), key);
        req.onsuccess = () => resolve();
        req.onerror = () => reject(req.error ?? new Error("indexeddb put failed"));
      });
    } catch {
      // Put failures (usually quota) are non-fatal — the boot
      // succeeded without the cache write.
    }
  }

  async delete(key: string): Promise<void> {
    try {
      const db = await this.#db();
      await new Promise<void>((resolve, reject) => {
        const tx = db.transaction(STORE_NAME, "readwrite");
        const store = tx.objectStore(STORE_NAME);
        const req = store.delete(key);
        req.onsuccess = () => resolve();
        req.onerror = () => reject(req.error ?? new Error("indexeddb delete failed"));
      });
    } catch {
      // Delete failure is non-fatal.
    }
  }
}

interface StoredRecord {
  schemaVersion: number;
  manifestBytes: Uint8Array;
  verifiedKid: string | null;
  digestClosure: readonly string[];
  extensions: Record<string, Uint8Array>;
}

function snapshotToRecord(s: Snapshot): StoredRecord {
  const extObj: Record<string, Uint8Array> = {};
  for (const [k, v] of s.extensions) extObj[k] = v;
  return {
    schemaVersion: s.schemaVersion,
    manifestBytes: s.manifestBytes,
    verifiedKid: s.verifiedKid,
    digestClosure: s.digestClosure,
    extensions: extObj,
  };
}

function recordToSnapshot(r: StoredRecord): Snapshot {
  const ext = new Map<string, Uint8Array>();
  for (const [k, v] of Object.entries(r.extensions)) ext.set(k, v);
  return {
    schemaVersion: r.schemaVersion,
    manifestBytes: r.manifestBytes,
    verifiedKid: r.verifiedKid,
    digestClosure: r.digestClosure,
    extensions: ext,
  };
}

function cloneSnapshot(s: Snapshot): Snapshot {
  const ext = new Map<string, Uint8Array>();
  for (const [k, v] of s.extensions) ext.set(k, new Uint8Array(v));
  return {
    schemaVersion: s.schemaVersion,
    manifestBytes: new Uint8Array(s.manifestBytes),
    verifiedKid: s.verifiedKid,
    digestClosure: [...s.digestClosure],
    extensions: ext,
  };
}

function openDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const idb = (globalThis as unknown as { indexedDB?: IDBFactory }).indexedDB;
    if (!idb) {
      reject(new Error("indexedDB is not available in this environment"));
      return;
    }
    const req = idb.open(DB_NAME, DB_VERSION);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(STORE_NAME)) {
        db.createObjectStore(STORE_NAME);
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new Error("indexeddb open failed"));
  });
}
