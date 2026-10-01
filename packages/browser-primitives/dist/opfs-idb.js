/**
 * Phase 4.2 — IndexedDB `wasmos:browser-opfs` backend.
 *
 * Alternative implementation of the `OpfsBackend` seam using
 * IndexedDB.  Useful when the composed artifact needs more than the
 * ~1 GiB OPFS quota the browser enforces on OPFS, or when the host
 * wants a flat keyed blob store rather than real OPFS semantics.
 *
 * Each (preopenIndex, path) tuple is one record in the object store.
 * Writes buffer in memory while the file is open, then flush on
 * `close()` to keep the IndexedDB round-trip count bounded.
 *
 * The IndexedDB access is written directly against the browser API
 * (no `idb` wrapper dep).  Call sites that already use `idb` or a
 * sibling store can pass their own `OpfsBackend` instead.
 */
import { OpfsError } from './opfs.js';
const DEFAULT_DB_NAME = 'wasmos-browser-opfs';
const DEFAULT_STORE = 'files';
const SCHEMA_VERSION = 1;
async function openDb(dbName, storeName) {
    return await new Promise((resolve, reject) => {
        const req = indexedDB.open(dbName, SCHEMA_VERSION);
        req.onupgradeneeded = () => {
            const db = req.result;
            if (!db.objectStoreNames.contains(storeName)) {
                db.createObjectStore(storeName);
            }
        };
        req.onsuccess = () => resolve(req.result);
        req.onerror = () => reject(req.error ?? new Error('indexedDB.open failed'));
    });
}
function tx(db, storeName, mode, op) {
    return new Promise((resolve, reject) => {
        const t = db.transaction(storeName, mode);
        const store = t.objectStore(storeName);
        const req = op(store);
        req.onsuccess = () => resolve(req.result);
        req.onerror = () => reject(req.error ?? new Error('idb tx failed'));
    });
}
export function createOpfsIdbBackend(opts) {
    const dbName = opts.dbName ?? DEFAULT_DB_NAME;
    const storeName = opts.storeName ?? DEFAULT_STORE;
    const preopens = [...opts.preopens];
    let dbPromise = null;
    const getDb = () => {
        if (!dbPromise)
            dbPromise = openDb(dbName, storeName);
        return dbPromise;
    };
    const key = (idx, path) => `${idx}/${path}`;
    const load = async (k) => {
        const db = await getDb();
        return await tx(db, storeName, 'readonly', (s) => s.get(k));
    };
    const save = async (k, record) => {
        const db = await getDb();
        await tx(db, storeName, 'readwrite', (s) => s.put(record, k));
    };
    return {
        listPreopens() {
            return [...preopens];
        },
        async open(preopenIndex, path, write) {
            if (preopenIndex < 0 || preopenIndex >= preopens.length) {
                throw new OpfsError('invalid-arg', `preopen index ${preopenIndex} out of range`);
            }
            const k = key(preopenIndex, path);
            let record = await load(k);
            if (!record) {
                if (!write)
                    throw new OpfsError('not-found', `${path} not found`);
                record = { bytes: new Uint8Array(), mtimeNs: 0n };
            }
            let bytes = record.bytes;
            let dirty = false;
            let closed = false;
            return {
                async read(offset, max) {
                    if (closed)
                        throw new OpfsError('bad-handle', 'read after close');
                    const off = Number(offset);
                    const n = Number(max);
                    if (off < 0 || n < 0)
                        throw new OpfsError('invalid-arg', 'negative offset or max');
                    const end = Math.min(bytes.length, off + n);
                    return off >= bytes.length ? new Uint8Array() : bytes.slice(off, end);
                },
                async write(offset, buf) {
                    if (closed)
                        throw new OpfsError('bad-handle', 'write after close');
                    const off = Number(offset);
                    const need = off + buf.length;
                    if (need > bytes.length) {
                        const grown = new Uint8Array(need);
                        grown.set(bytes);
                        bytes = grown;
                    }
                    bytes.set(buf, off);
                    dirty = true;
                    return BigInt(buf.length);
                },
                async stat() {
                    return {
                        kind: 'regular-file',
                        size: BigInt(bytes.length),
                        mtimeNs: record?.mtimeNs ?? 0n,
                    };
                },
                async close() {
                    if (closed)
                        return;
                    closed = true;
                    if (dirty) {
                        await save(k, { bytes, mtimeNs: BigInt(Date.now()) * 1000000n });
                    }
                },
            };
        },
    };
}
//# sourceMappingURL=opfs-idb.js.map