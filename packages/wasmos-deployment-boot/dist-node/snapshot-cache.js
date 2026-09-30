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
/** Compute the snapshot key from manifest bytes (sha256, hex). */
export async function snapshotKey(manifestBytes) {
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
export class MemorySnapshotStore {
    #entries = new Map();
    async get(key) {
        const s = this.#entries.get(key);
        return s ? cloneSnapshot(s) : null;
    }
    async put(key, snapshot) {
        this.#entries.set(key, cloneSnapshot(snapshot));
    }
    async delete(key) {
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
export class IndexedDbSnapshotStore {
    #dbPromise = null;
    async #db() {
        if (!this.#dbPromise) {
            this.#dbPromise = openDb();
        }
        return this.#dbPromise;
    }
    async get(key) {
        try {
            const db = await this.#db();
            return await new Promise((resolve, reject) => {
                const tx = db.transaction(STORE_NAME, "readonly");
                const store = tx.objectStore(STORE_NAME);
                const req = store.get(key);
                req.onsuccess = () => {
                    const record = req.result;
                    if (!record || record.schemaVersion !== SCHEMA_VERSION) {
                        resolve(null);
                        return;
                    }
                    resolve(recordToSnapshot(record));
                };
                req.onerror = () => reject(req.error ?? new Error("indexeddb get failed"));
            });
        }
        catch {
            // Treat every I/O failure as a miss — the cache is an
            // accelerator, not truth.
            return null;
        }
    }
    async put(key, snapshot) {
        try {
            const db = await this.#db();
            await new Promise((resolve, reject) => {
                const tx = db.transaction(STORE_NAME, "readwrite");
                const store = tx.objectStore(STORE_NAME);
                const req = store.put(snapshotToRecord(snapshot), key);
                req.onsuccess = () => resolve();
                req.onerror = () => reject(req.error ?? new Error("indexeddb put failed"));
            });
        }
        catch {
            // Put failures (usually quota) are non-fatal — the boot
            // succeeded without the cache write.
        }
    }
    async delete(key) {
        try {
            const db = await this.#db();
            await new Promise((resolve, reject) => {
                const tx = db.transaction(STORE_NAME, "readwrite");
                const store = tx.objectStore(STORE_NAME);
                const req = store.delete(key);
                req.onsuccess = () => resolve();
                req.onerror = () => reject(req.error ?? new Error("indexeddb delete failed"));
            });
        }
        catch {
            // Delete failure is non-fatal.
        }
    }
}
function snapshotToRecord(s) {
    const extObj = {};
    for (const [k, v] of s.extensions)
        extObj[k] = v;
    return {
        schemaVersion: s.schemaVersion,
        manifestBytes: s.manifestBytes,
        verifiedKid: s.verifiedKid,
        digestClosure: s.digestClosure,
        extensions: extObj,
    };
}
function recordToSnapshot(r) {
    const ext = new Map();
    for (const [k, v] of Object.entries(r.extensions))
        ext.set(k, v);
    return {
        schemaVersion: r.schemaVersion,
        manifestBytes: r.manifestBytes,
        verifiedKid: r.verifiedKid,
        digestClosure: r.digestClosure,
        extensions: ext,
    };
}
function cloneSnapshot(s) {
    const ext = new Map();
    for (const [k, v] of s.extensions)
        ext.set(k, new Uint8Array(v));
    return {
        schemaVersion: s.schemaVersion,
        manifestBytes: new Uint8Array(s.manifestBytes),
        verifiedKid: s.verifiedKid,
        digestClosure: [...s.digestClosure],
        extensions: ext,
    };
}
function openDb() {
    return new Promise((resolve, reject) => {
        const idb = globalThis.indexedDB;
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
//# sourceMappingURL=snapshot-cache.js.map