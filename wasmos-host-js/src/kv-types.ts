/**
 * Shared TypeScript types for `wasmos:host/kv` bindings.
 *
 * Layer-1 host primitive per ADR-0004 — a thin JS-side wrapper over
 * a key-value store with a per-operation reconciliation journal.
 * The higher-level continuity KV *profile* (`wasmos:continuity/kv`)
 * sits above this and carries its own, narrower type surface — see
 * `continuity-types.ts` for that.
 *
 * ## Variant marshaling convention
 *
 * WIT variants map to the tagged-union shape jco / wit-js-bindgen
 * produce on the JS side: `{ tag: '<case>', val?: <payload> }`. The
 * `val` slot carries the WIT variant arm's named record verbatim
 * (its fields flattened as an object), or is omitted for arms that
 * carry no payload. Matches `marshal.ts`'s `looksLikeVariant`
 * heuristic.
 *
 * ## Broken-out from `kv-protocol.ts`
 *
 * Kept in a standalone module so runtime-agnostic callers (tests,
 * downstream consumers that just want to name a KV outcome type)
 * don't have to pull in the Map<>-backed protocol implementation.
 * Mirrors the http-types.ts / http-protocol.ts split.
 */

// -----------------------------------------------------------------------------
// Outcomes — `variant kv-op-outcome`
// -----------------------------------------------------------------------------

/**
 * Committed-arm payload for [`KvOpOutcome`]. `previous` is the value
 * observed before the operation, or `undefined` for a miss.
 */
export interface KvCommittedOutcome {
  readonly previous: Uint8Array | undefined
}

/** Rejected-arm payload for [`KvOpOutcome`]. Reserved for future policy paths. */
export interface KvRejectedOutcome {
  readonly reason: string
}

/**
 * The recorded outcome of a single `wasmos:host/kv` operation.
 *
 * - `committed` — the operation was applied (or, for `get`, the
 *   store was consulted). `previous` is the value observed before
 *   the op, or `undefined` for a miss.
 * - `rejected` — the host refused the operation by policy. Not
 *   produced by the in-memory reference impl; reserved for future
 *   rejection paths.
 * - `uncertain` — the host cannot prove whether the mutation took.
 *   Callers MUST treat this as `effect-status::indeterminate` and
 *   reconcile via `lookupOp` after any handoff.
 */
export type KvOpOutcome =
  | { readonly tag: 'committed'; readonly val: KvCommittedOutcome }
  | { readonly tag: 'rejected'; readonly val: KvRejectedOutcome }
  | { readonly tag: 'uncertain' }

// -----------------------------------------------------------------------------
// Errors — `variant kv-error`
// -----------------------------------------------------------------------------

/**
 * Errors surfaced across every operation on `wasmos:host/kv`.
 *
 * - `unknown-namespace` — the namespace was never declared via
 *   `createNamespace`. Caller declares it and retries.
 * - `key-not-found` — a `get` targeted a key that does not exist.
 *   Distinct from a `null` value so profile code can decide whether
 *   to synthesise a default. NOTE: the in-memory reference impl in
 *   this package returns `committed { previous: none }` for missing
 *   keys rather than this variant (matching the Rust reference); the
 *   variant is present in the type surface for parity with the WIT.
 * - `internal` — anything else (host substrate failure, malformed
 *   snapshot bytes, out-of-space, ...). The payload is a diagnostic
 *   string; callers SHOULD NOT branch on its content.
 */
export type KvError =
  | { readonly tag: 'unknown-namespace'; readonly val: string }
  | { readonly tag: 'key-not-found'; readonly val: string }
  | { readonly tag: 'internal'; readonly val: string }

// -----------------------------------------------------------------------------
// Result envelope — `result<T, kv-error>`
// -----------------------------------------------------------------------------

/**
 * WIT `result<T, E>` shape as jco / wit-js-bindgen emit it on the JS
 * side: `{ tag: 'ok', val: T } | { tag: 'err', val: E }`. Matches
 * marshal.ts's `cv-result-ok` / `cv-result-err` wrap heuristic.
 *
 * Reused for continuity types via the alias in `continuity-types.ts`.
 */
export type KvResult<T> =
  | { readonly tag: 'ok'; readonly val: T }
  | { readonly tag: 'err'; readonly val: KvError }

/** Shorthand for the very common `result<_, kv-error>` case. */
export type KvUnitResult =
  | { readonly tag: 'ok' }
  | { readonly tag: 'err'; readonly val: KvError }

// -----------------------------------------------------------------------------
// Snapshot payload — internal, opaque to guests but typed here so
// the snapshot/restore JSON round-trip is checkable.
// -----------------------------------------------------------------------------

/**
 * On-the-wire shape of the snapshot blob the in-memory reference
 * impl produces. Guests MUST treat `list<u8>` snapshot bytes as
 * opaque per the WIT; this type is host-internal and exists to keep
 * the JSON encoding/decoding honest.
 *
 * Uint8Array values are serialised as plain number arrays so the
 * JSON payload round-trips through `JSON.stringify` / `JSON.parse`
 * without a base64 hop. Snapshot blobs stay small (test/demo scale)
 * so the ~4x expansion vs. base64 is fine.
 */
export interface KvSnapshotPayload {
  readonly version: 1
  /** namespace name → key → value bytes as a plain number array. */
  readonly namespaces: Record<string, Record<string, number[]>>
  /** operation-id → recorded outcome. Uint8Array previous encoded as number arrays. */
  readonly journal: Record<string, KvSnapshotJournalOutcome>
  /** insertion order of operation-ids so a restore preserves it. */
  readonly opOrder: readonly string[]
}

/**
 * Journal-side shape of a recorded outcome. `previous` is a number
 * array (JSON-friendly) rather than a Uint8Array to keep the
 * snapshot payload directly `JSON.stringify`-able.
 */
export type KvSnapshotJournalOutcome =
  | { readonly tag: 'committed'; readonly previous: number[] | null }
  | { readonly tag: 'rejected'; readonly reason: string }
  | { readonly tag: 'uncertain' }
