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
import { type OpfsBackend } from './opfs.js';
export interface OpfsIdbOptions {
    /** Preopen labels in index order.  E.g. ['/models', '/inputs']. */
    preopens: string[];
    /** IndexedDB database name.  Default: 'wasmos-browser-opfs'. */
    dbName?: string;
    /** Object-store name.  Default: 'files'. */
    storeName?: string;
}
export declare function createOpfsIdbBackend(opts: OpfsIdbOptions): OpfsBackend;
//# sourceMappingURL=opfs-idb.d.ts.map