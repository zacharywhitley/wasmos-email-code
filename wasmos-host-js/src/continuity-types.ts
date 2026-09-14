/**
 * Shared TypeScript types for `wasmos:continuity/*` bindings.
 *
 * Mirrors the WIT type universe in
 * `wasmos/wit/deps/wasmos-continuity/types.wit` field-for-field so
 * a round-trip through the WIT surface preserves every field. All
 * variants surface as `{ tag, val? }` tagged unions per
 * `marshal.ts` / jco convention.
 *
 * ## u64 → BigInt
 *
 * Per the WIT header note: `u64` fields exceed JavaScript's safe
 * integer range and MUST be surfaced as `BigInt`, never `Number`.
 * This applies to `generation.value`, `workload-id.high` and
 * `.low`, and `snapshot-generated-event.envelope-bytes`. Attempting
 * to compare a BigInt to a Number throws, so the guard is
 * self-enforcing at first-mistake — never silent truncation.
 *
 * ## Blake3 digests
 *
 * `component-digest::blake3` and `integrity::blake3` carry a 32-byte
 * `list<u8>` payload. Represented as `Uint8Array` here; consumers
 * MUST reject other lengths as malformed per the WIT contract.
 */

// -----------------------------------------------------------------------------
// Identity
// -----------------------------------------------------------------------------

/**
 * Opaque, portable identity of a logical workload. Backed by a UUID
 * (v7 in the reference substrate). Encoded as two `u64` halves so the
 * wire shape is exact 128 bits without a runtime length check.
 * Convention: `high` is the leading 8 bytes, `low` the trailing 8
 * bytes, both big-endian relative to the UUID's canonical textual
 * form.
 *
 * `high` and `low` are `BigInt` — they routinely exceed
 * `Number.MAX_SAFE_INTEGER`.
 */
export interface WorkloadId {
  readonly high: bigint
  readonly low: bigint
}

/**
 * Monotonic freeze/restore counter. The source is at
 * `generation.value = n`; a successful restore on the destination
 * activates `generation.value = n + 1`. `value` is `BigInt` — it can
 * exceed `Number.MAX_SAFE_INTEGER`.
 */
export interface Generation {
  readonly value: bigint
}

// -----------------------------------------------------------------------------
// Digests
// -----------------------------------------------------------------------------

/**
 * Content hash of a component binary. `blake3` payload is exactly 32
 * bytes; guests and hosts MUST reject other lengths as malformed.
 * The variant shape is future-proofed for a replacement algorithm.
 */
export type ComponentDigest = { readonly tag: 'blake3'; readonly val: Uint8Array }

/**
 * Content digest over an `envelope-body`'s canonical bytes. The
 * canonical form is JSON with sorted object keys — same contract as
 * the Rust `canonical_bytes` implementation. `blake3` payload is
 * exactly 32 bytes.
 */
export type Integrity = { readonly tag: 'blake3'; readonly val: Uint8Array }

// -----------------------------------------------------------------------------
// Component identity
// -----------------------------------------------------------------------------

export interface ComponentIdentity {
  readonly name: string
  readonly version: string
  readonly digest: ComponentDigest
}

// -----------------------------------------------------------------------------
// Logical state
// -----------------------------------------------------------------------------

/**
 * Advisory tag naming how `logical-state.bytes` is encoded. The
 * substrate never decodes the bytes — this tag exists so the
 * workload's own restore path can reject envelopes it does not
 * understand.
 */
export type LogicalEncoding =
  | { readonly tag: 'opaque' }
  | { readonly tag: 'json' }
  | { readonly tag: 'postcard' }
  | { readonly tag: 'bincode' }
  | { readonly tag: 'cbor' }
  | { readonly tag: 'custom'; readonly val: string }

export interface LogicalState {
  readonly encoding: LogicalEncoding
  readonly bytes: Uint8Array
}

// -----------------------------------------------------------------------------
// Resource state
// -----------------------------------------------------------------------------

/**
 * What the destination is expected to do with a resource on restore.
 * Mirrors the State Continuity Profile dispositions.
 */
export type Disposition =
  | 'revalidate'
  | 'recreate'
  | 'reconnect'
  | 'reject'
  | 'reauthorize'

export interface ResourceState {
  readonly profile: string
  readonly logicalId: string
  readonly disposition: Disposition
  readonly profileState: Uint8Array
}

// -----------------------------------------------------------------------------
// Effect state
// -----------------------------------------------------------------------------

/**
 * Whether a side effect completed before freeze. `indeterminate` is
 * a first-class outcome: the source cannot always prove completion
 * after a hard failure.
 */
export type EffectStatus =
  | 'not-started'
  | 'in-flight'
  | 'completed'
  | 'failed'
  | 'indeterminate'

/** How the destination is allowed to re-drive an effect. */
export type ReplayPolicy =
  | 'idempotent'
  | 'query'
  | 'compensate'
  | 'never'

/**
 * A side effect whose completion crossed a semantic boundary during
 * freeze. `resourceId` maps to `resource-id` in the WIT — renamed
 * from `resource` on the WIT side because `resource` is a keyword.
 */
export interface EffectState {
  readonly operationId: string
  readonly profile: string
  readonly resourceId: string
  readonly status: EffectStatus
  readonly idempotencyKey: string | undefined
  readonly replayPolicy: ReplayPolicy
  readonly payload: Uint8Array
}

// -----------------------------------------------------------------------------
// Capability & compatibility
// -----------------------------------------------------------------------------

export interface CapabilityRequirement {
  readonly name: string
  readonly scope: string | undefined
  readonly claimsJson: string
}

export interface CompatibilityRequirement {
  readonly feature: string
  readonly minimumVersion: string | undefined
  readonly reason: string | undefined
}

// -----------------------------------------------------------------------------
// Envelope
// -----------------------------------------------------------------------------

/**
 * Version of the resource-profile semantics the envelope was produced
 * against. Independent of `envelope-body.envelope-version` because
 * profile evolution and envelope-shape evolution move at different
 * rates. `value` is `u32` on the WIT side — fits safely in `number`.
 */
export interface ProfileVersion {
  readonly value: number
}

export interface EnvelopeBody {
  readonly envelopeVersion: number
  readonly profileVersion: ProfileVersion
  readonly workloadId: WorkloadId
  readonly sourceGeneration: Generation
  readonly component: ComponentIdentity
  readonly graphId: string | undefined
  readonly logicalState: LogicalState
  readonly resourceState: readonly ResourceState[]
  readonly effectState: readonly EffectState[]
  readonly capabilityRequirements: readonly CapabilityRequirement[]
  readonly compatibilityRequirements: readonly CompatibilityRequirement[]
}

export interface ContinuityEnvelope {
  readonly body: EnvelopeBody
  readonly integrity: Integrity
}

// -----------------------------------------------------------------------------
// Errors — collapsed guest-visible surface
// -----------------------------------------------------------------------------

export interface UnsupportedVersionInfo {
  readonly found: number
  readonly supported: number
}

export interface GenerationRegressionInfo {
  readonly envelope: Generation
  readonly destination: Generation
}

/**
 * Collapsed guest-visible error surface. The Rust semantic model
 * splits errors across `FreezeError`, `RestoreError`, `EnvelopeError`,
 * and profile-defined error types; at the WIT boundary they fold
 * into one variant so guests do not have to pattern-match on a
 * package-per-call basis.
 */
export type ContinuityError =
  | { readonly tag: 'not-at-safe-point' }
  | { readonly tag: 'envelope-integrity-mismatch' }
  | { readonly tag: 'unsupported-version'; readonly val: UnsupportedVersionInfo }
  | {
      readonly tag: 'generation-regression'
      readonly val: GenerationRegressionInfo
    }
  | { readonly tag: 'rejected'; readonly val: string }
  | { readonly tag: 'not-found'; readonly val: string }
  | { readonly tag: 'incompatible'; readonly val: string }
  | { readonly tag: 'authority-denied'; readonly val: string }
  | { readonly tag: 'internal'; readonly val: string }

/** WIT `result<T, continuity-error>` shape. See `KvResult` in kv-types.ts. */
export type ContinuityResult<T> =
  | { readonly tag: 'ok'; readonly val: T }
  | { readonly tag: 'err'; readonly val: ContinuityError }

// -----------------------------------------------------------------------------
// Audit
// -----------------------------------------------------------------------------

/**
 * The outcome of reconciling an `indeterminate` effect against its
 * resource profile after a handoff.
 */
export type ReconciliationOutcome =
  | 'succeeded'
  | 'failed'
  | 'indeterminate'
  | 'compensated'
  | 'ignored'

// Event payload records — one per variant arm of `continuity-event`.
// The WIT declares these as named records because variant arms carry
// a single type each; keep the same shapes here.

export interface FreezeRequestedEvent {
  readonly workloadId: WorkloadId
  readonly sourceGeneration: Generation
  readonly reason: string | undefined
}

export interface SafePointReachedEvent {
  readonly workloadId: WorkloadId
  readonly sourceGeneration: Generation
}

export interface SnapshotGeneratedEvent {
  readonly workloadId: WorkloadId
  readonly sourceGeneration: Generation
  /** BigInt — `u64` byte count on the WIT side. */
  readonly envelopeBytes: bigint
}

export interface HandoffInitiatedEvent {
  readonly workloadId: WorkloadId
  readonly sourceGeneration: Generation
  readonly destination: string
}

export interface DestinationAcceptedEvent {
  readonly workloadId: WorkloadId
  readonly sourceGeneration: Generation
}

export interface SourceFencedEvent {
  readonly workloadId: WorkloadId
  readonly fencedAt: Generation
}

export interface DestinationActivatedEvent {
  readonly workloadId: WorkloadId
  readonly activatedGeneration: Generation
}

export interface ResourceReboundEvent {
  readonly workloadId: WorkloadId
  readonly profile: string
  readonly logicalId: string
}

export interface EffectReconciledEvent {
  readonly workloadId: WorkloadId
  readonly operationId: string
  readonly outcome: ReconciliationOutcome
}

export interface MigrationRejectedEvent {
  readonly workloadId: WorkloadId
  readonly sourceGeneration: Generation
  readonly reason: string
}

/**
 * Significant lifecycle transition surfaced for audit. Emitted by
 * the guest via `substrate.emit-audit-event`; the substrate hands
 * them off to the platform's audit / secure-log sink.
 */
export type ContinuityEvent =
  | { readonly tag: 'freeze-requested'; readonly val: FreezeRequestedEvent }
  | { readonly tag: 'safe-point-reached'; readonly val: SafePointReachedEvent }
  | { readonly tag: 'snapshot-generated'; readonly val: SnapshotGeneratedEvent }
  | { readonly tag: 'handoff-initiated'; readonly val: HandoffInitiatedEvent }
  | {
      readonly tag: 'destination-accepted'
      readonly val: DestinationAcceptedEvent
    }
  | { readonly tag: 'source-fenced'; readonly val: SourceFencedEvent }
  | {
      readonly tag: 'destination-activated'
      readonly val: DestinationActivatedEvent
    }
  | { readonly tag: 'resource-rebound'; readonly val: ResourceReboundEvent }
  | { readonly tag: 'effect-reconciled'; readonly val: EffectReconciledEvent }
  | { readonly tag: 'migration-rejected'; readonly val: MigrationRejectedEvent }

// -----------------------------------------------------------------------------
// Continuity-KV profile — narrower than `wasmos:host/kv`.
// -----------------------------------------------------------------------------

/** The three ops the profile understands. See `wasmos:continuity/kv`. */
export type ContinuityKvOpKind =
  | { readonly tag: 'get'; readonly val: ContinuityKvGetArgs }
  | { readonly tag: 'put'; readonly val: ContinuityKvPutArgs }
  | { readonly tag: 'delete'; readonly val: ContinuityKvDeleteArgs }

export interface ContinuityKvGetArgs {
  readonly namespace: string
  readonly key: string
}

export interface ContinuityKvPutArgs {
  readonly namespace: string
  readonly key: string
  readonly value: Uint8Array
}

export interface ContinuityKvDeleteArgs {
  readonly namespace: string
  readonly key: string
}

/**
 * One request against the store. `id` is the reconciliation handle
 * — stable across the caller's retries; the profile journals this
 * and answers replays without re-mutating.
 */
export interface ContinuityKvOp {
  readonly id: string
  readonly idempotencyKey: string | undefined
  readonly kind: ContinuityKvOpKind
}

export interface ContinuityKvCommitted {
  readonly previous: Uint8Array | undefined
}

export interface ContinuityKvRejected {
  readonly reason: string
}

/** Outcome the profile records for a `ContinuityKvOp`. Shape parity with `KvOpOutcome`. */
export type ContinuityKvOpOutcome =
  | { readonly tag: 'committed'; readonly val: ContinuityKvCommitted }
  | { readonly tag: 'rejected'; readonly val: ContinuityKvRejected }
  | { readonly tag: 'uncertain' }

/**
 * Errors surfaced by the continuity-KV profile. Narrower than the
 * host primitive's error surface — a `key-not-found` from the
 * primitive maps to `kv-op-outcome::committed { previous: none }`
 * at this layer (a legitimate outcome, not an error).
 */
export type ContinuityKvError =
  | { readonly tag: 'unknown-namespace'; readonly val: string }
  | { readonly tag: 'internal'; readonly val: string }

export type ContinuityKvResult<T> =
  | { readonly tag: 'ok'; readonly val: T }
  | { readonly tag: 'err'; readonly val: ContinuityKvError }

export type ContinuityKvUnitResult =
  | { readonly tag: 'ok' }
  | { readonly tag: 'err'; readonly val: ContinuityKvError }
