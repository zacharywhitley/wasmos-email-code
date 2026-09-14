/**
 * Runtime-agnostic in-memory implementation of the `wasmos:host/kv`
 * Layer-1 primitive.
 *
 * Mirrors the reference Rust implementation in
 * `wasm-continuity/crates/wasm-continuity-kv-backend/src/lib.rs`
 * feature-for-feature:
 *
 *   - per-namespace `Map<string, Uint8Array>` data map,
 *   - per-store journal keyed by operation-id preserving the first
 *     recorded outcome (replays return it verbatim without touching
 *     the store),
 *   - insertion-order op ledger so a snapshot round-trip preserves
 *     replay-order,
 *   - JSON snapshot / restore of both data and journal so a
 *     destination can answer `lookupOp` for pre-snapshot ops.
 *
 * ## Sync semantics
 *
 * Every method is fully synchronous. The `wasmos:host/kv` interface
 * is declared non-async in WIT and the JS host binding must satisfy
 * that shape without JSPI's async escape hatch. The underlying
 * store is a pure in-memory Map<> so no I/O sits behind these calls
 * on any runtime — the same class works verbatim in the browser,
 * Node, and workerd. No SharedArrayBuffer proxy is needed (contrast
 * `http-protocol.ts`, whose sync-fetch bridge exists solely because
 * `fetch()` is async).
 *
 * ## Runtime-agnostic
 *
 * This module has zero platform imports — no `node:` builtins, no
 * DOM globals. The per-environment factory modules
 * (`kv-browser.ts`, `kv-node.ts`, `kv-jspi.ts`) all reduce to a
 * re-export of `makeKvImports` here because there is nothing
 * per-environment to do: the in-memory store's behavior is
 * runtime-independent. Sibling `http-*` modules that DO differ
 * per environment (SAB vs. JSPI vs. Workers stub) motivated the
 * fan-out; kept the fan-out here for the file-layout parity the
 * project's phase-plan calls out even though the per-env modules
 * are thin.
 *
 * ## Variant marshaling
 *
 * All variants (`kv-op-outcome`, `kv-error`) surface as
 * `{ tag, val? }` per `marshal.ts` / jco convention. `result<T, E>`
 * surfaces as `{ tag: 'ok', val: T } | { tag: 'err', val: E }`. The
 * import bundle exported by `makeKvImports` calls the class methods
 * directly, so wit-js-bindgen / jco emit-adapters see the exact
 * shapes their generated consumers expect.
 */

import type {
  KvError,
  KvOpOutcome,
  KvResult,
  KvSnapshotJournalOutcome,
  KvSnapshotPayload,
  KvUnitResult,
} from './kv-types.js'

export type {
  KvCommittedOutcome,
  KvError,
  KvOpOutcome,
  KvRejectedOutcome,
  KvResult,
  KvSnapshotJournalOutcome,
  KvSnapshotPayload,
  KvUnitResult,
} from './kv-types.js'

const _enc = new TextEncoder()
const _dec = new TextDecoder()

// -----------------------------------------------------------------------------
// Helpers for building tagged values ergonomically.
// -----------------------------------------------------------------------------

/** Committed-outcome builder — jco variant shape. */
export function committed(previous: Uint8Array | undefined): KvOpOutcome {
  return { tag: 'committed', val: { previous } }
}

/** Rejected-outcome builder — jco variant shape. Reserved for policy paths. */
export function rejected(reason: string): KvOpOutcome {
  return { tag: 'rejected', val: { reason } }
}

/** Uncertain-outcome sentinel — the `Indeterminate` effect-status producer. */
export const uncertain: KvOpOutcome = { tag: 'uncertain' }

/** unknown-namespace error builder. */
export function unknownNamespaceError(name: string): KvError {
  return { tag: 'unknown-namespace', val: name }
}

/** internal-error builder — free-form diagnostic. */
export function internalError(message: string): KvError {
  return { tag: 'internal', val: message }
}

// -----------------------------------------------------------------------------
// KvProtocol — the in-memory implementation. Instantiate once per
// host, wire via `makeKvImports(store)` into the imports bundle.
// -----------------------------------------------------------------------------

/**
 * Where in the apply path an injected failure should fire. Provided
 * so tests (and demos exercising the "Indeterminate" reconciliation
 * path) can simulate the two substrate conditions the parent design
 * distinguishes:
 *
 * - `before-commit` — the store is untouched, the caller sees a
 *   thrown `KvError`; equivalent to a hard-failure that the caller
 *   can safely treat as "did not happen".
 * - `after-commit-before-ack` — the store IS mutated and journalled,
 *   but the caller only learns `KvOpOutcome::uncertain`; the
 *   substrate condition that makes the `Indeterminate` effect-status
 *   necessary.
 *
 * Arming is consumed by a single `apply`; replays that hit the
 * journal do NOT consume it. Matches the Rust reference impl.
 */
export type KvFailurePoint = 'before-commit' | 'after-commit-before-ack'

/**
 * In-memory `wasmos:host/kv` implementation. One instance per host;
 * every capability/component grant against KV shares the same
 * namespace / journal state (per the WIT: the store is a shared
 * platform primitive, not per-guest).
 *
 * All methods are synchronous. Instances are safe to construct
 * eagerly at outer load time — no I/O or globals are touched by the
 * constructor.
 */
export class KvProtocol {
  private readonly namespaces = new Map<string, Map<string, Uint8Array>>()
  private readonly journal = new Map<string, KvOpOutcome>()
  private readonly opOrder: string[] = []
  private armedFailure: KvFailurePoint | undefined

  /**
   * Declare a namespace. Idempotent — redeclaring is a no-op
   * (matches the WIT contract).
   */
  createNamespace(namespace: string): KvUnitResult {
    if (!this.namespaces.has(namespace)) {
      this.namespaces.set(namespace, new Map<string, Uint8Array>())
    }
    return { tag: 'ok' }
  }

  /**
   * Read `key` from `namespace`. The `operationId` is journalled so
   * a replay returns the same recorded outcome; reads are journalled
   * so a caller can reconcile a `get` whose response was lost.
   * `idempotencyKey` is opaque metadata echoed into the journal for
   * profile-layer bookkeeping (currently unused by the primitive).
   */
  get(
    namespace: string,
    key: string,
    operationId: string,
    idempotencyKey?: string,
  ): KvResult<KvOpOutcome> {
    void idempotencyKey
    return this.applyMutation(namespace, operationId, () => {
      const bucket = this.namespaces.get(namespace)
      // Namespace existence checked in applyMutation; bucket must exist.
      const value = bucket!.get(key)
      // Return a defensive copy so callers can't mutate the stored bytes.
      return committed(value === undefined ? undefined : copyBytes(value))
    })
  }

  /**
   * Write `value` at `key` in `namespace`. Returns the previous
   * value under `committed.previous` (or `undefined` if the key was
   * unset). Value bytes are copied on ingress so the caller can
   * reuse / mutate their buffer freely.
   */
  put(
    namespace: string,
    key: string,
    value: Uint8Array,
    operationId: string,
    idempotencyKey?: string,
  ): KvResult<KvOpOutcome> {
    void idempotencyKey
    return this.applyMutation(namespace, operationId, () => {
      const bucket = this.namespaces.get(namespace)!
      const prior = bucket.get(key)
      bucket.set(key, copyBytes(value))
      return committed(prior === undefined ? undefined : copyBytes(prior))
    })
  }

  /**
   * Delete `key` from `namespace`. Returns the removed value under
   * `committed.previous` (or `undefined` if the key was unset).
   */
  delete(
    namespace: string,
    key: string,
    operationId: string,
    idempotencyKey?: string,
  ): KvResult<KvOpOutcome> {
    void idempotencyKey
    return this.applyMutation(namespace, operationId, () => {
      const bucket = this.namespaces.get(namespace)!
      const prior = bucket.get(key)
      bucket.delete(key)
      return committed(prior === undefined ? undefined : copyBytes(prior))
    })
  }

  /**
   * Look up the recorded outcome of a previously-issued operation
   * by `operationId`. Returns `undefined` if the host has no record
   * of that id — either it was never issued or the journal has been
   * pruned. Used by profile code to reconcile
   * `effect-status::indeterminate` after a handoff.
   */
  lookupOp(operationId: string): KvOpOutcome | undefined {
    const rec = this.journal.get(operationId)
    if (rec === undefined) return undefined
    return cloneOutcome(rec)
  }

  /**
   * Snapshot `namespace` (data map + operation journal) to an opaque
   * byte blob. The encoding is host-defined; guests MUST treat the
   * bytes as opaque.
   *
   * This impl serialises as UTF-8 JSON of the [`KvSnapshotPayload`]
   * shape — the journal is snapshot-scoped globally (the journal is
   * shared across namespaces in this impl, matching the Rust
   * reference) so a snapshot of *any* namespace carries the full
   * journal. That mirrors the Rust `snapshot()` semantics; a future
   * per-namespace scoping would require partitioning the journal
   * during apply which is out of scope for the MVP.
   */
  snapshotNamespace(namespace: string): KvResult<Uint8Array> {
    if (!this.namespaces.has(namespace)) {
      return { tag: 'err', val: unknownNamespaceError(namespace) }
    }
    const payload: KvSnapshotPayload = {
      version: 1,
      namespaces: namespacesToJson(this.namespaces),
      journal: journalToJson(this.journal),
      opOrder: [...this.opOrder],
    }
    let bytes: Uint8Array
    try {
      bytes = _enc.encode(JSON.stringify(payload))
    } catch (e) {
      return { tag: 'err', val: internalError(`snapshot encode: ${errText(e)}`) }
    }
    return { tag: 'ok', val: bytes }
  }

  /**
   * Restore `namespace` from `snapshot` bytes previously produced by
   * `snapshotNamespace`. Overwrites any existing data + journal for
   * the entire store (see snapshotNamespace's namespace-scoping note).
   *
   * Returns `internal` error if the bytes aren't valid UTF-8 JSON,
   * don't match the [`KvSnapshotPayload`] shape, or reference a
   * `version` this host does not recognise.
   */
  restoreNamespace(namespace: string, snapshot: Uint8Array): KvUnitResult {
    let payload: KvSnapshotPayload
    try {
      const text = _dec.decode(snapshot)
      payload = JSON.parse(text) as KvSnapshotPayload
    } catch (e) {
      return {
        tag: 'err',
        val: internalError(`restore decode: ${errText(e)}`),
      }
    }
    if (
      typeof payload !== 'object' ||
      payload === null ||
      payload.version !== 1 ||
      typeof payload.namespaces !== 'object' ||
      typeof payload.journal !== 'object' ||
      !Array.isArray(payload.opOrder)
    ) {
      return {
        tag: 'err',
        val: internalError(`restore: malformed snapshot payload`),
      }
    }
    // The parameter is retained for WIT-signature parity but not used
    // to gate the write — snapshots carry the whole store, and the
    // Rust reference restores it wholesale. Keeping this the same
    // behavior avoids introducing a per-namespace journal split
    // outside its own ADR.
    void namespace

    this.namespaces.clear()
    for (const [name, entries] of Object.entries(payload.namespaces)) {
      const bucket = new Map<string, Uint8Array>()
      for (const [key, byteArr] of Object.entries(entries)) {
        bucket.set(key, new Uint8Array(byteArr))
      }
      this.namespaces.set(name, bucket)
    }

    this.journal.clear()
    for (const [opId, journalled] of Object.entries(payload.journal)) {
      this.journal.set(opId, journalOutcomeFromJson(journalled))
    }
    this.opOrder.length = 0
    for (const id of payload.opOrder) {
      if (typeof id === 'string') this.opOrder.push(id)
    }
    return { tag: 'ok' }
  }

  // -------------------------------------------------------------------------
  // Test hooks — matches the Rust reference impl's `inject_failure` /
  // `journal_ids` surface so cross-impl parity tests can share the
  // same test vectors.
  // -------------------------------------------------------------------------

  /**
   * Arm the next mutating [`get`](Self::get) / [`put`](Self::put) /
   * [`delete`](Self::delete) call to simulate a failure at `point`.
   * Consumed on use; replays that hit the journal do not consume it.
   */
  injectFailure(point: KvFailurePoint): void {
    this.armedFailure = point
  }

  /** Op ids in the order they were first applied. Test / reconciliation aid. */
  journalIds(): string[] {
    return [...this.opOrder]
  }

  // -------------------------------------------------------------------------
  // Internal helpers
  // -------------------------------------------------------------------------

  /**
   * Shared entry point for the three mutating verbs. Handles the
   * journal short-circuit, namespace-existence check, and armed
   * failure injection — the caller's closure is only invoked when
   * the store is about to be consulted / mutated.
   */
  private applyMutation(
    namespace: string,
    operationId: string,
    apply: () => KvOpOutcome,
  ): KvResult<KvOpOutcome> {
    // Journal replay wins BEFORE any other check — matches the Rust
    // reference. A replay of a previously-successful op MUST return
    // the recorded outcome even if the namespace has since been
    // dropped from the store; a replay MUST NOT consume an armed
    // failure.
    const existing = this.journal.get(operationId)
    if (existing !== undefined) {
      return { tag: 'ok', val: cloneOutcome(existing) }
    }

    if (!this.namespaces.has(namespace)) {
      return { tag: 'err', val: unknownNamespaceError(namespace) }
    }

    const armed = this.armedFailure
    this.armedFailure = undefined
    if (armed === 'before-commit') {
      return {
        tag: 'err',
        val: internalError('injected pre-commit failure'),
      }
    }

    const outcome = apply()
    this.journal.set(operationId, cloneOutcome(outcome))
    this.opOrder.push(operationId)

    if (armed === 'after-commit-before-ack') {
      return { tag: 'ok', val: uncertain }
    }
    return { tag: 'ok', val: cloneOutcome(outcome) }
  }
}

// -----------------------------------------------------------------------------
// Import-bundle assembly — the shape wit-js-bindgen / jco expect
// under the `wasmos:host/kv` key of the outer imports object.
// -----------------------------------------------------------------------------

/**
 * Build the `wasmos:host/kv` import bundle backed by `protocol`.
 *
 * Keys use kebab-case per the WIT convention (jco emits kebab-case
 * for function names; the versioned-key remap is the caller's
 * responsibility, matching the http bundle).
 *
 * A single `KvProtocol` instance is safe to share across the process
 * — the store is a shared platform primitive per the WIT.
 */
export function makeKvImports(
  protocol: KvProtocol,
): Record<string, unknown> {
  return {
    'create-namespace': (namespace: string): KvUnitResult =>
      protocol.createNamespace(namespace),
    get: (
      namespace: string,
      key: string,
      operationId: string,
      idempotencyKey?: string,
    ): KvResult<KvOpOutcome> =>
      protocol.get(namespace, key, operationId, idempotencyKey),
    put: (
      namespace: string,
      key: string,
      value: Uint8Array,
      operationId: string,
      idempotencyKey?: string,
    ): KvResult<KvOpOutcome> =>
      protocol.put(namespace, key, value, operationId, idempotencyKey),
    delete: (
      namespace: string,
      key: string,
      operationId: string,
      idempotencyKey?: string,
    ): KvResult<KvOpOutcome> =>
      protocol.delete(namespace, key, operationId, idempotencyKey),
    'lookup-op': (operationId: string): KvOpOutcome | undefined =>
      protocol.lookupOp(operationId),
    'snapshot-namespace': (namespace: string): KvResult<Uint8Array> =>
      protocol.snapshotNamespace(namespace),
    'restore-namespace': (
      namespace: string,
      snapshot: Uint8Array,
    ): KvUnitResult => protocol.restoreNamespace(namespace, snapshot),
  }
}

// -----------------------------------------------------------------------------
// Internal serialisation helpers
// -----------------------------------------------------------------------------

function namespacesToJson(
  nsMap: ReadonlyMap<string, ReadonlyMap<string, Uint8Array>>,
): Record<string, Record<string, number[]>> {
  const out: Record<string, Record<string, number[]>> = {}
  for (const [name, bucket] of nsMap) {
    const inner: Record<string, number[]> = {}
    for (const [key, value] of bucket) {
      inner[key] = Array.from(value)
    }
    out[name] = inner
  }
  return out
}

function journalToJson(
  journal: ReadonlyMap<string, KvOpOutcome>,
): Record<string, KvSnapshotJournalOutcome> {
  const out: Record<string, KvSnapshotJournalOutcome> = {}
  for (const [opId, outcome] of journal) {
    out[opId] = journalOutcomeToJson(outcome)
  }
  return out
}

function journalOutcomeToJson(o: KvOpOutcome): KvSnapshotJournalOutcome {
  switch (o.tag) {
    case 'committed':
      return {
        tag: 'committed',
        previous: o.val.previous === undefined ? null : Array.from(o.val.previous),
      }
    case 'rejected':
      return { tag: 'rejected', reason: o.val.reason }
    case 'uncertain':
      return { tag: 'uncertain' }
  }
}

function journalOutcomeFromJson(j: KvSnapshotJournalOutcome): KvOpOutcome {
  switch (j.tag) {
    case 'committed':
      return committed(j.previous === null ? undefined : new Uint8Array(j.previous))
    case 'rejected':
      return rejected(j.reason)
    case 'uncertain':
      return uncertain
  }
}

function cloneOutcome(o: KvOpOutcome): KvOpOutcome {
  switch (o.tag) {
    case 'committed':
      return committed(o.val.previous === undefined ? undefined : copyBytes(o.val.previous))
    case 'rejected':
      return rejected(o.val.reason)
    case 'uncertain':
      return uncertain
  }
}

function copyBytes(b: Uint8Array): Uint8Array {
  const out = new Uint8Array(b.length)
  out.set(b)
  return out
}

function errText(e: unknown): string {
  if (e instanceof Error) return e.message
  return String(e)
}
