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
export declare function snapshotKey(manifestBytes: Uint8Array | ArrayBuffer): Promise<string>;
/**
 * In-process store. Useful for tests, workerd, and any embedder
 * where IndexedDB is unavailable or undesirable.
 */
export declare class MemorySnapshotStore implements SnapshotStore {
    #private;
    get(key: string): Promise<Snapshot | null>;
    put(key: string, snapshot: Snapshot): Promise<void>;
    delete(key: string): Promise<void>;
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
export declare class IndexedDbSnapshotStore implements SnapshotStore {
    #private;
    get(key: string): Promise<Snapshot | null>;
    put(key: string, snapshot: Snapshot): Promise<void>;
    delete(key: string): Promise<void>;
}
