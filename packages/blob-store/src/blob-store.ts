// @wasmos/blob-store runtime — the JS-side mirror of the WIT
// `wasmos:blob-store/blob-store` interface + an in-memory
// reference provider mirroring the Rust reference in
// `crates/wasmos-blob-store`.
//
// Central design shape:
//
//   The WIT `blob-store` interface exposes six verbs. JS callers
//   consume them behind an async surface (a real provider drives
//   I/O — network round-trip to a filesystem-backed daemon, an
//   S3 endpoint, a componentised backend); a pure in-memory
//   provider trivially satisfies the async signature.
//
//   `createInMemoryBlobStore(options?)` returns a `BlobStore`
//   implementation that mirrors the Rust reference in
//   `crates/wasmos-blob-store` — same key validation, same
//   size-cap semantics, same overwrite / put-strict / delete
//   behaviour. The two references stay in lockstep so a caller
//   can port a fixture between languages without behavioural
//   drift.

import type {
  BlobMetadata,
  BlobStoreError,
  PutRequest,
} from "./types.js";

/**
 * Maximum UTF-8 byte length of a valid key. Anything longer is
 * rejected with `BlobStoreError::InvalidKey`. Mirrors the
 * `MAX_KEY_BYTES` constant in `crates/wasmos-blob-store/src/lib.rs`
 * and the "≤1024 bytes" clause on `type key = string;` in the WIT.
 */
export const MAX_KEY_BYTES = 1024;

/**
 * JS-side counterpart to `wasmos:blob-store/blob-store`. Six verbs,
 * all async — real providers drive I/O, and a pure in-memory
 * provider trivially satisfies the async signature.
 *
 * Errors surface as thrown values. Providers SHOULD throw the
 * result of `toError(err)` on the raw WIT error (see `./errors.ts`)
 * so `.name` reflects the variant tag and callers can `switch` on
 * it without string-matching the message.
 */
export interface BlobStore {
  /**
   * Store `request.bytes` under `request.key`. Creates on
   * absence; overwrites on presence — the overwritten bytes are
   * gone (no versioning). Returns the resulting metadata with
   * `contentType` echoed, `byteLength` matching the payload, and
   * timestamps updated (`createdAtMs` preserved on overwrite,
   * `updatedAtMs` bumped on every write).
   *
   * `put` NEVER throws `not-found` — the whole point is to create
   * on absence. It DOES throw `invalid-key`, `storage-full`, and
   * `internal`.
   */
  put(request: PutRequest): Promise<BlobMetadata>;

  /**
   * Store `request.bytes` under `request.key` IF AND ONLY IF the
   * key does not already exist. Throws `key-conflict` if it does.
   * Use this for idempotent-safe uploads where the caller wants a
   * hard error rather than an overwrite when they double-fire a
   * request.
   */
  putStrict(request: PutRequest): Promise<BlobMetadata>;

  /**
   * Fetch a blob's metadata + bytes in one call. Throws
   * `not-found` if the key isn't present. Bytes are materialised
   * as `Uint8Array` — the JS-idiomatic peer of the WIT
   * `list<u8>`.
   */
  get(key: string): Promise<{ metadata: BlobMetadata; bytes: Uint8Array }>;

  /**
   * Fetch a blob's metadata without its bytes. Throws `not-found`
   * if the key isn't present. Cheap probe for
   * existence + size + content-type + timestamps.
   */
  head(key: string): Promise<BlobMetadata>;

  /**
   * Remove a blob. Throws `not-found` if the key wasn't present —
   * deleting a missing key is an error, not a no-op. Callers who
   * want "delete-if-exists" probe with `head` first or ignore the
   * thrown `DatasetNotFoundError`.
   */
  delete(key: string): Promise<void>;

  /**
   * Enumerate blob metadata, filtered by an optional prefix.
   * `prefix === undefined` matches every key; `prefix === "some/"`
   * returns every blob whose key begins with that exact byte
   * sequence. Result is sorted by key in ASCII byte order,
   * ascending. No pagination in v0.1.0 — see the WIT module doc.
   */
  list(prefix?: string): Promise<BlobMetadata[]>;
}

/**
 * Options for `createInMemoryBlobStore`. Every field is optional;
 * default construction produces an unbounded store using the
 * system wall clock.
 */
export interface InMemoryBlobStoreOptions {
  /**
   * Per-blob byte cap. A `put` (or `putStrict`) whose
   * `request.bytes.length` exceeds this fails with
   * `storage-full`. Absent = unbounded. Mirrors the Rust
   * reference's `with_max_blob_size` builder.
   */
  maxBlobSize?: number;
  /**
   * Pin the epoch-millis clock to a caller-supplied source. Used
   * by tests to make timestamp assertions deterministic (the
   * default reads `Date.now()`). The reader receives no arguments
   * and returns the current epoch-millis reading.
   */
  now?: () => number;
}

interface StoredBlob {
  bytes: Uint8Array;
  metadata: BlobMetadata;
}

/**
 * Turn a WIT-shape `BlobStoreError` variant into a JS `Error`
 * whose `.name` reflects the variant tag. Providers that surface
 * failures through the JS interface use standard `throw`
 * semantics; this helper is the recommended lift for provider
 * authors so consumer code can `switch` on `.name` without
 * string-matching the message.
 */
export function toError(err: BlobStoreError): Error {
  const message =
    err.tag === "storage-full"
      ? "blob-store: storage full"
      : `blob-store: ${err.tag}: ${err.val}`;
  const e = new Error(message);
  switch (err.tag) {
    case "not-found":
      e.name = "BlobStoreNotFoundError";
      break;
    case "key-conflict":
      e.name = "BlobStoreKeyConflictError";
      break;
    case "storage-full":
      e.name = "BlobStoreStorageFullError";
      break;
    case "permission-denied":
      e.name = "BlobStorePermissionDeniedError";
      break;
    case "invalid-key":
      e.name = "BlobStoreInvalidKeyError";
      break;
    case "internal":
      e.name = "BlobStoreInternalError";
      break;
  }
  return e;
}

// ---------------------------------------------------------------------------
// Key + payload validation — mirrors the Rust reference's rules.
// ---------------------------------------------------------------------------

const encoder = new TextEncoder();

function validateKey(key: string): void {
  if (key.length === 0) {
    throw toError({ tag: "invalid-key", val: "empty key" });
  }
  // The WIT contract says ≤1024 UTF-8 bytes, not ≤1024 code units.
  // A key of 1024 ASCII characters is fine; a key of 512 emoji is
  // more than 1024 bytes and gets rejected.
  const byteLen = encoder.encode(key).length;
  if (byteLen > MAX_KEY_BYTES) {
    throw toError({
      tag: "invalid-key",
      val: `key exceeds ${MAX_KEY_BYTES}-byte limit: ${byteLen} bytes`,
    });
  }
  if (key.includes("\0")) {
    throw toError({ tag: "invalid-key", val: "key contains NUL byte" });
  }
}

function validateSize(bytes: Uint8Array, maxBlobSize: number | undefined): void {
  if (maxBlobSize !== undefined && bytes.length > maxBlobSize) {
    throw toError({
      tag: "storage-full",
    });
  }
}

// ---------------------------------------------------------------------------
// In-memory reference provider
// ---------------------------------------------------------------------------

/**
 * In-memory reference implementation of `BlobStore`. Mirrors the
 * Rust reference in `crates/wasmos-blob-store` — same key
 * validation, same size-cap semantics, same overwrite /
 * put-strict / delete behaviour, same list-sorted ordering.
 *
 * The store is backed by a `Map<string, StoredBlob>`; every
 * mutation runs synchronously in the returned Promise (the JS
 * event loop provides the async surface for free). Bytes are
 * stored as `Uint8Array`; the store COPIES the caller's bytes on
 * `put` so a subsequent mutation of the caller's buffer does not
 * leak into the store's copy.
 *
 * Two clones of `createInMemoryBlobStore()` are INDEPENDENT
 * stores — this is the opposite of the Rust reference, which
 * shares an `Arc<Mutex<..>>` across `Clone` copies. JS callers
 * who want a shared store keep a single handle and pass it
 * around by reference.
 */
export function createInMemoryBlobStore(
  options: InMemoryBlobStoreOptions = {},
): BlobStore {
  const map = new Map<string, StoredBlob>();
  const now = options.now ?? (() => Date.now());
  const maxBlobSize = options.maxBlobSize;

  function nowMs(): number {
    // Every clock reading floors to an integer — the WIT type is
    // `u64` epoch-millis, and Date.now() already returns an
    // integer, but a caller-supplied `now` might not. Flooring
    // matches the Rust reference's u64 semantics.
    return Math.floor(now());
  }

  return {
    async put(request) {
      validateKey(request.key);
      // Convert number[] (WIT wire shape) or Uint8Array (idiomatic
      // JS) into a stable Uint8Array snapshot so subsequent
      // mutations of the caller's buffer don't leak.
      const bytes = toUint8ArrayCopy(request.bytes);
      validateSize(bytes, maxBlobSize);
      const nms = nowMs();
      const existing = map.get(request.key);
      const metadata: BlobMetadata = {
        key: request.key,
        contentType: request.contentType,
        byteLength: BigInt(bytes.length),
        createdAtMs: existing ? existing.metadata.createdAtMs : BigInt(nms),
        updatedAtMs: BigInt(nms),
      };
      map.set(request.key, { bytes, metadata });
      return metadata;
    },

    async putStrict(request) {
      validateKey(request.key);
      const bytes = toUint8ArrayCopy(request.bytes);
      validateSize(bytes, maxBlobSize);
      if (map.has(request.key)) {
        throw toError({ tag: "key-conflict", val: request.key });
      }
      const nms = nowMs();
      const metadata: BlobMetadata = {
        key: request.key,
        contentType: request.contentType,
        byteLength: BigInt(bytes.length),
        createdAtMs: BigInt(nms),
        updatedAtMs: BigInt(nms),
      };
      map.set(request.key, { bytes, metadata });
      return metadata;
    },

    async get(key) {
      validateKey(key);
      const stored = map.get(key);
      if (!stored) {
        throw toError({ tag: "not-found", val: key });
      }
      // Copy on read so a caller mutating the returned buffer
      // cannot corrupt the store's copy — same defensive shape as
      // the write path.
      return {
        metadata: stored.metadata,
        bytes: new Uint8Array(stored.bytes),
      };
    },

    async head(key) {
      validateKey(key);
      const stored = map.get(key);
      if (!stored) {
        throw toError({ tag: "not-found", val: key });
      }
      return stored.metadata;
    },

    async delete(key) {
      validateKey(key);
      if (!map.delete(key)) {
        throw toError({ tag: "not-found", val: key });
      }
    },

    async list(prefix) {
      const out: BlobMetadata[] = [];
      for (const stored of map.values()) {
        if (prefix === undefined || stored.metadata.key.startsWith(prefix)) {
          out.push(stored.metadata);
        }
      }
      // Sort by key in JS string order — for ASCII this agrees
      // with the WIT "ASCII byte order" contract. Non-ASCII keys
      // sort by UTF-16 code unit, which diverges from the Rust
      // reference's UTF-8 byte order for surrogate-pair
      // characters; the WIT contract is silent on non-ASCII
      // ordering so both are legal implementations.
      out.sort((a, b) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
      return out;
    },
  };
}

/**
 * Normalise a byte payload to a fresh `Uint8Array`. Accepts a
 * `Uint8Array` (idiomatic JS) or a `number[]` (the WIT wire
 * shape) — every caller's payload flows through this so the
 * store's copy is independent of what the caller kept.
 */
function toUint8ArrayCopy(bytes: Uint8Array | number[]): Uint8Array {
  if (bytes instanceof Uint8Array) {
    // Slice so a subsequent caller-side mutation doesn't leak.
    return bytes.slice();
  }
  return Uint8Array.from(bytes);
}
