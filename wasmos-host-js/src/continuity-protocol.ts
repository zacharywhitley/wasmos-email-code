/**
 * JS-side implementation of the `wasmos:continuity/*` host imports.
 *
 * Two interfaces:
 *
 *   - `wasmos:continuity/substrate` — the narrow "fence + audit"
 *     surface guests use to (1) verify they still hold authority
 *     via `verify-active` and (2) log lifecycle transitions via
 *     `emit-audit-event`. Backed by a shared [`FenceGuard`] for
 *     the fence check and an in-memory `ContinuityEvent[]` for the
 *     audit sink (exposed for tests / demos to inspect).
 *
 *   - `wasmos:continuity/kv` — the Layer-2 continuity-KV *profile*.
 *     Distinct from the Layer-1 `wasmos:host/kv` primitive; the
 *     profile speaks the guest-friendly `kv-op` union and delegates
 *     to a primitive-side [`KvProtocol`] for storage. The mapping
 *     is intentionally straightforward — this is the smallest
 *     profile the phase-4 demo needs, not the full State
 *     Continuity Profile.
 *
 * Dependency-injected — the substrate takes a `FenceGuard`; the
 * continuity-KV profile takes a `KvProtocol`. Neither owns its
 * dependency, so callers can share the same store / guard across
 * multiple registrations (e.g. the outer host and a nested
 * component's imports bundle both wired to the same fence).
 *
 * ## Sync semantics
 *
 * Everything here is synchronous — matches the WIT interface
 * declarations and the wasm→JS sync boundary. Because the
 * underlying `KvProtocol` and `FenceGuard` are pure in-memory
 * primitives, no SAB / JSPI bridging is required at any layer.
 * The per-environment factory modules (`continuity-browser.ts`,
 * `continuity-node.ts`, `continuity-jspi.ts`) are consequently
 * thin re-exports; see their headers for the rationale.
 *
 * ## Variant marshaling
 *
 * All variants surface as `{ tag, val? }` per the project convention
 * (`marshal.ts` / jco / wit-js-bindgen). `result<T, E>` surfaces as
 * `{ tag: 'ok', val: T } | { tag: 'err', val: E }`.
 */

import type {
  ContinuityError,
  ContinuityEvent,
  ContinuityKvError,
  ContinuityKvOp,
  ContinuityKvOpOutcome,
  ContinuityKvResult,
  ContinuityKvUnitResult,
  ContinuityResult,
  Generation,
} from './continuity-types.js'
import { FenceError, FenceGuard } from './continuity-fence.js'
import type { KvOpOutcome, KvProtocol } from './kv-protocol.js'

export type {
  ContinuityError,
  ContinuityEvent,
  ContinuityKvError,
  ContinuityKvOp,
  ContinuityKvOpOutcome,
  ContinuityKvResult,
  ContinuityKvUnitResult,
  ContinuityResult,
  Generation,
  WorkloadId,
} from './continuity-types.js'

// -----------------------------------------------------------------------------
// Substrate protocol — verify-active + emit-audit-event
// -----------------------------------------------------------------------------

/**
 * Options for constructing a [`SubstrateProtocol`].
 */
export interface SubstrateProtocolOptions {
  /**
   * The fence guard `verifyActive` consults. Callers typically
   * share a single guard across the substrate driver and the
   * guest-facing host bindings; pass the same reference to both.
   */
  readonly fence: FenceGuard
  /**
   * Optional forwarding hook for `emit-audit-event`. If set, every
   * event is BOTH pushed onto the in-memory `auditLog` AND passed
   * to this callback synchronously (fire-and-forget from the
   * substrate's perspective, matching the WIT contract). Callbacks
   * that throw are caught and swallowed — the audit path must
   * never fail the guest's mutation.
   */
  readonly onAuditEvent?: (event: ContinuityEvent) => void
}

/**
 * JS-side implementation of `wasmos:continuity/substrate`.
 *
 * Backed by a [`FenceGuard`] for the fence check and a plain JS
 * `ContinuityEvent[]` for the audit sink. The audit array is
 * exposed via [`auditLog`] so tests and demos can inspect what the
 * guest emitted; production embedders typically wire the
 * `onAuditEvent` forwarder to a durable audit channel instead of
 * (or in addition to) using the in-memory array.
 *
 * Neither method blocks the event loop — `verifyActive` is a
 * synchronous guard read, `emitAuditEvent` is a push into an array.
 */
export class SubstrateProtocol {
  private readonly fence: FenceGuard
  private readonly onAudit: ((event: ContinuityEvent) => void) | undefined
  private readonly _auditLog: ContinuityEvent[] = []

  constructor(options: SubstrateProtocolOptions) {
    this.fence = options.fence
    this.onAudit = options.onAuditEvent
  }

  /**
   * Live view of the audit-event log. Mutations by the substrate
   * driver (`.length = 0` to clear between tests) are visible to
   * every holder because this returns the backing array itself.
   * Test callers that want an immutable snapshot should `slice()`.
   */
  get auditLog(): readonly ContinuityEvent[] {
    return this._auditLog
  }

  /** Fence guard the protocol consults. Exposed so tests can drive transitions. */
  get fenceGuard(): FenceGuard {
    return this.fence
  }

  /**
   * `emit-audit-event(event)` — WIT signature is void (fire-and-forget).
   * Pushes the event into the in-memory log and forwards to
   * `onAuditEvent` if configured. Forwarder throws are swallowed so
   * the guest never observes an audit-path failure.
   */
  emitAuditEvent(event: ContinuityEvent): void {
    this._auditLog.push(event)
    if (this.onAudit) {
      try {
        this.onAudit(event)
      } catch {
        // Deliberate — the WIT declares emit-audit-event as returning
        // void. Any error the sink raises must not surface to the
        // guest, otherwise a flaky audit destination could break the
        // primary control path.
      }
    }
  }

  /**
   * `verify-active() -> result<generation, continuity-error>`.
   *
   * Consults the fence guard. `Active` returns
   * `{ tag: 'ok', val: <generation> }`; `Quiescing` /  `Fenced` map
   * to `{ tag: 'err', val: <continuity-error> }`. Never throws — the
   * guest MUST be able to observe the error variant deterministically
   * so it can cease side effects.
   *
   * Mapping (matches Rust's semantic-model collapse from
   * `FenceError` to `ContinuityError`):
   *
   *   - `active(g)`      → `ok(g)`
   *   - `quiescing(g)`   → `err(rejected(reason))` — the workload is
   *     mid-freeze; a mutation attempt is a policy rejection.
   *   - `fenced(g)`      → `err(generation-regression(...))` — the
   *     source has been superseded by a later destination; carry
   *     the source's last-held generation as both envelope and
   *     destination so the guest can see the boundary without a
   *     separate destination-generation lookup.
   */
  verifyActive(): ContinuityResult<Generation> {
    try {
      const gen = this.fence.verifyActive()
      return { tag: 'ok', val: gen }
    } catch (e) {
      if (e instanceof FenceError) {
        return { tag: 'err', val: fenceErrorToContinuityError(e) }
      }
      // Should never happen — FenceGuard.verifyActive only throws
      // FenceError. If a caller monkey-patches it, degrade gracefully.
      return {
        tag: 'err',
        val: {
          tag: 'internal',
          val: `verify-active: unexpected error: ${errText(e)}`,
        },
      }
    }
  }
}

/**
 * Convert a `FenceError` (thrown by `FenceGuard.verifyActive`) into
 * the corresponding `continuity-error` variant. Kept private to
 * this module because the mapping is opinionated — a Quiescing
 * state isn't a WIT-level `not-at-safe-point` (that's the freeze
 * path) but a policy rejection; a Fenced state is the
 * source-superseded case, i.e. a generation-regression.
 */
function fenceErrorToContinuityError(err: FenceError): ContinuityError {
  switch (err.info.kind) {
    case 'quiescing':
      return {
        tag: 'rejected',
        val: `workload is quiescing at generation ${err.info.sinceGeneration.value}; no mutations permitted`,
      }
    case 'fenced':
      return {
        tag: 'generation-regression',
        val: {
          envelope: err.info.atGeneration,
          destination: err.info.atGeneration,
        },
      }
    case 'invalid-transition':
      // verifyActive doesn't produce this variant; if it somehow
      // does (monkey-patched guard) surface it as internal.
      return {
        tag: 'internal',
        val: `verify-active: unexpected invalid-transition from FenceGuard`,
      }
  }
}

// -----------------------------------------------------------------------------
// Continuity-KV protocol — Layer-2 profile over the Layer-1 primitive
// -----------------------------------------------------------------------------

/**
 * Options for constructing a [`ContinuityKvProtocol`].
 */
export interface ContinuityKvProtocolOptions {
  /**
   * The Layer-1 KV primitive to delegate to. Kept as a dependency
   * (not composed) so callers can share the same store across the
   * primitive binding (`wasmos:host/kv`) and the profile binding
   * (`wasmos:continuity/kv`) — a real deployment often exposes
   * both interfaces to the guest and the two views must see the
   * same data / journal.
   */
  readonly kv: KvProtocol
}

/**
 * JS-side implementation of `wasmos:continuity/kv`.
 *
 * The profile layer's job is to (a) speak the guest-friendly `kv-op`
 * union, (b) delegate to the primitive for actual storage, and (c)
 * translate primitive-side outcomes into the profile's slightly
 * different variant / error surfaces.
 *
 * Key differences vs the primitive:
 *
 *   - primitive `key-not-found` DOES NOT surface here; the
 *     primitive's `get` returns `committed { previous: none }` for
 *     misses, which is exactly what the profile forwards.
 *   - primitive-level errors (`unknown-namespace` / `internal`) map
 *     directly onto the profile's narrower `ContinuityKvError`
 *     variant.
 *
 * `apply` funnels the union into per-verb calls on the primitive
 * and re-tags the outcome. `lookupOp` forwards verbatim.
 */
export class ContinuityKvProtocol {
  private readonly kv: KvProtocol

  constructor(options: ContinuityKvProtocolOptions) {
    this.kv = options.kv
  }

  /**
   * `create-namespace(namespace) -> result<_, kv-error>`.
   *
   * Delegates to the primitive. Primitive-level errors are re-tagged
   * into the profile's narrower `ContinuityKvError` variant.
   */
  createNamespace(namespace: string): ContinuityKvUnitResult {
    const primitiveResult = this.kv.createNamespace(namespace)
    if (primitiveResult.tag === 'ok') return { tag: 'ok' }
    return {
      tag: 'err',
      val: primitiveErrorToProfileError(primitiveResult.val),
    }
  }

  /**
   * `apply(op) -> result<kv-op-outcome, kv-error>`.
   *
   * Journalled by the primitive — replays of a previously-seen
   * `op.id` return the recorded outcome without re-mutating.
   */
  apply(op: ContinuityKvOp): ContinuityKvResult<ContinuityKvOpOutcome> {
    const primitiveResult = dispatchKvOp(this.kv, op)
    if (primitiveResult.tag === 'err') {
      return {
        tag: 'err',
        val: primitiveErrorToProfileError(primitiveResult.val),
      }
    }
    return { tag: 'ok', val: primitiveOutcomeToProfileOutcome(primitiveResult.val) }
  }

  /**
   * `lookup-op(op-id) -> option<kv-op-outcome>`.
   *
   * `undefined` maps to WIT `option::none`; a recorded outcome maps
   * to `option::some(kv-op-outcome)` after re-tagging through the
   * profile's variant surface.
   */
  lookupOp(opId: string): ContinuityKvOpOutcome | undefined {
    const rec = this.kv.lookupOp(opId)
    if (rec === undefined) return undefined
    return primitiveOutcomeToProfileOutcome(rec)
  }
}

function dispatchKvOp(
  kv: KvProtocol,
  op: ContinuityKvOp,
): ReturnType<KvProtocol['get']> {
  switch (op.kind.tag) {
    case 'get':
      return kv.get(op.kind.val.namespace, op.kind.val.key, op.id, op.idempotencyKey)
    case 'put':
      return kv.put(
        op.kind.val.namespace,
        op.kind.val.key,
        op.kind.val.value,
        op.id,
        op.idempotencyKey,
      )
    case 'delete':
      return kv.delete(op.kind.val.namespace, op.kind.val.key, op.id, op.idempotencyKey)
  }
}

function primitiveErrorToProfileError(
  err: { tag: 'unknown-namespace' | 'key-not-found' | 'internal'; val: string },
): ContinuityKvError {
  switch (err.tag) {
    case 'unknown-namespace':
      return { tag: 'unknown-namespace', val: err.val }
    case 'internal':
      return { tag: 'internal', val: err.val }
    case 'key-not-found':
      // Not surfaced through the primitive impl in this package
      // (misses become committed{previous:none}); if a future
      // primitive-side backend surfaces this variant, fold it into
      // internal here rather than adding a new profile variant.
      return { tag: 'internal', val: `key-not-found: ${err.val}` }
  }
}

function primitiveOutcomeToProfileOutcome(
  outcome: KvOpOutcome,
): ContinuityKvOpOutcome {
  switch (outcome.tag) {
    case 'committed':
      return { tag: 'committed', val: { previous: outcome.val.previous } }
    case 'rejected':
      return { tag: 'rejected', val: { reason: outcome.val.reason } }
    case 'uncertain':
      return { tag: 'uncertain' }
  }
}

// -----------------------------------------------------------------------------
// Import-bundle assembly
// -----------------------------------------------------------------------------

/**
 * Build the `wasmos:continuity/substrate` import bundle backed by
 * `protocol`. Function names are kebab-case per the WIT convention.
 */
export function makeSubstrateImports(
  protocol: SubstrateProtocol,
): Record<string, unknown> {
  return {
    'emit-audit-event': (event: ContinuityEvent): void =>
      protocol.emitAuditEvent(event),
    'verify-active': (): ContinuityResult<Generation> => protocol.verifyActive(),
  }
}

/**
 * Build the `wasmos:continuity/kv` import bundle backed by `protocol`.
 * Function names are kebab-case per the WIT convention.
 */
export function makeContinuityKvImports(
  protocol: ContinuityKvProtocol,
): Record<string, unknown> {
  return {
    'create-namespace': (namespace: string): ContinuityKvUnitResult =>
      protocol.createNamespace(namespace),
    apply: (
      op: ContinuityKvOp,
    ): ContinuityKvResult<ContinuityKvOpOutcome> => protocol.apply(op),
    'lookup-op': (opId: string): ContinuityKvOpOutcome | undefined =>
      protocol.lookupOp(opId),
  }
}

function errText(e: unknown): string {
  if (e instanceof Error) return e.message
  return String(e)
}
