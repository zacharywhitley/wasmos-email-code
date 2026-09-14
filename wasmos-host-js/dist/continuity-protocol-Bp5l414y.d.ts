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
interface WorkloadId {
    readonly high: bigint;
    readonly low: bigint;
}
/**
 * Monotonic freeze/restore counter. The source is at
 * `generation.value = n`; a successful restore on the destination
 * activates `generation.value = n + 1`. `value` is `BigInt` — it can
 * exceed `Number.MAX_SAFE_INTEGER`.
 */
interface Generation {
    readonly value: bigint;
}
/**
 * Content hash of a component binary. `blake3` payload is exactly 32
 * bytes; guests and hosts MUST reject other lengths as malformed.
 * The variant shape is future-proofed for a replacement algorithm.
 */
type ComponentDigest = {
    readonly tag: 'blake3';
    readonly val: Uint8Array;
};
/**
 * Content digest over an `envelope-body`'s canonical bytes. The
 * canonical form is JSON with sorted object keys — same contract as
 * the Rust `canonical_bytes` implementation. `blake3` payload is
 * exactly 32 bytes.
 */
type Integrity = {
    readonly tag: 'blake3';
    readonly val: Uint8Array;
};
interface ComponentIdentity {
    readonly name: string;
    readonly version: string;
    readonly digest: ComponentDigest;
}
/**
 * Advisory tag naming how `logical-state.bytes` is encoded. The
 * substrate never decodes the bytes — this tag exists so the
 * workload's own restore path can reject envelopes it does not
 * understand.
 */
type LogicalEncoding = {
    readonly tag: 'opaque';
} | {
    readonly tag: 'json';
} | {
    readonly tag: 'postcard';
} | {
    readonly tag: 'bincode';
} | {
    readonly tag: 'cbor';
} | {
    readonly tag: 'custom';
    readonly val: string;
};
interface LogicalState {
    readonly encoding: LogicalEncoding;
    readonly bytes: Uint8Array;
}
/**
 * What the destination is expected to do with a resource on restore.
 * Mirrors the State Continuity Profile dispositions.
 */
type Disposition = 'revalidate' | 'recreate' | 'reconnect' | 'reject' | 'reauthorize';
interface ResourceState {
    readonly profile: string;
    readonly logicalId: string;
    readonly disposition: Disposition;
    readonly profileState: Uint8Array;
}
/**
 * Whether a side effect completed before freeze. `indeterminate` is
 * a first-class outcome: the source cannot always prove completion
 * after a hard failure.
 */
type EffectStatus = 'not-started' | 'in-flight' | 'completed' | 'failed' | 'indeterminate';
/** How the destination is allowed to re-drive an effect. */
type ReplayPolicy = 'idempotent' | 'query' | 'compensate' | 'never';
/**
 * A side effect whose completion crossed a semantic boundary during
 * freeze. `resourceId` maps to `resource-id` in the WIT — renamed
 * from `resource` on the WIT side because `resource` is a keyword.
 */
interface EffectState {
    readonly operationId: string;
    readonly profile: string;
    readonly resourceId: string;
    readonly status: EffectStatus;
    readonly idempotencyKey: string | undefined;
    readonly replayPolicy: ReplayPolicy;
    readonly payload: Uint8Array;
}
interface CapabilityRequirement {
    readonly name: string;
    readonly scope: string | undefined;
    readonly claimsJson: string;
}
interface CompatibilityRequirement {
    readonly feature: string;
    readonly minimumVersion: string | undefined;
    readonly reason: string | undefined;
}
/**
 * Version of the resource-profile semantics the envelope was produced
 * against. Independent of `envelope-body.envelope-version` because
 * profile evolution and envelope-shape evolution move at different
 * rates. `value` is `u32` on the WIT side — fits safely in `number`.
 */
interface ProfileVersion {
    readonly value: number;
}
interface EnvelopeBody {
    readonly envelopeVersion: number;
    readonly profileVersion: ProfileVersion;
    readonly workloadId: WorkloadId;
    readonly sourceGeneration: Generation;
    readonly component: ComponentIdentity;
    readonly graphId: string | undefined;
    readonly logicalState: LogicalState;
    readonly resourceState: readonly ResourceState[];
    readonly effectState: readonly EffectState[];
    readonly capabilityRequirements: readonly CapabilityRequirement[];
    readonly compatibilityRequirements: readonly CompatibilityRequirement[];
}
interface ContinuityEnvelope {
    readonly body: EnvelopeBody;
    readonly integrity: Integrity;
}
interface UnsupportedVersionInfo {
    readonly found: number;
    readonly supported: number;
}
interface GenerationRegressionInfo {
    readonly envelope: Generation;
    readonly destination: Generation;
}
/**
 * Collapsed guest-visible error surface. The Rust semantic model
 * splits errors across `FreezeError`, `RestoreError`, `EnvelopeError`,
 * and profile-defined error types; at the WIT boundary they fold
 * into one variant so guests do not have to pattern-match on a
 * package-per-call basis.
 */
type ContinuityError = {
    readonly tag: 'not-at-safe-point';
} | {
    readonly tag: 'envelope-integrity-mismatch';
} | {
    readonly tag: 'unsupported-version';
    readonly val: UnsupportedVersionInfo;
} | {
    readonly tag: 'generation-regression';
    readonly val: GenerationRegressionInfo;
} | {
    readonly tag: 'rejected';
    readonly val: string;
} | {
    readonly tag: 'not-found';
    readonly val: string;
} | {
    readonly tag: 'incompatible';
    readonly val: string;
} | {
    readonly tag: 'authority-denied';
    readonly val: string;
} | {
    readonly tag: 'internal';
    readonly val: string;
};
/** WIT `result<T, continuity-error>` shape. See `KvResult` in kv-types.ts. */
type ContinuityResult<T> = {
    readonly tag: 'ok';
    readonly val: T;
} | {
    readonly tag: 'err';
    readonly val: ContinuityError;
};
/**
 * The outcome of reconciling an `indeterminate` effect against its
 * resource profile after a handoff.
 */
type ReconciliationOutcome = 'succeeded' | 'failed' | 'indeterminate' | 'compensated' | 'ignored';
interface FreezeRequestedEvent {
    readonly workloadId: WorkloadId;
    readonly sourceGeneration: Generation;
    readonly reason: string | undefined;
}
interface SafePointReachedEvent {
    readonly workloadId: WorkloadId;
    readonly sourceGeneration: Generation;
}
interface SnapshotGeneratedEvent {
    readonly workloadId: WorkloadId;
    readonly sourceGeneration: Generation;
    /** BigInt — `u64` byte count on the WIT side. */
    readonly envelopeBytes: bigint;
}
interface HandoffInitiatedEvent {
    readonly workloadId: WorkloadId;
    readonly sourceGeneration: Generation;
    readonly destination: string;
}
interface DestinationAcceptedEvent {
    readonly workloadId: WorkloadId;
    readonly sourceGeneration: Generation;
}
interface SourceFencedEvent {
    readonly workloadId: WorkloadId;
    readonly fencedAt: Generation;
}
interface DestinationActivatedEvent {
    readonly workloadId: WorkloadId;
    readonly activatedGeneration: Generation;
}
interface ResourceReboundEvent {
    readonly workloadId: WorkloadId;
    readonly profile: string;
    readonly logicalId: string;
}
interface EffectReconciledEvent {
    readonly workloadId: WorkloadId;
    readonly operationId: string;
    readonly outcome: ReconciliationOutcome;
}
interface MigrationRejectedEvent {
    readonly workloadId: WorkloadId;
    readonly sourceGeneration: Generation;
    readonly reason: string;
}
/**
 * Significant lifecycle transition surfaced for audit. Emitted by
 * the guest via `substrate.emit-audit-event`; the substrate hands
 * them off to the platform's audit / secure-log sink.
 */
type ContinuityEvent = {
    readonly tag: 'freeze-requested';
    readonly val: FreezeRequestedEvent;
} | {
    readonly tag: 'safe-point-reached';
    readonly val: SafePointReachedEvent;
} | {
    readonly tag: 'snapshot-generated';
    readonly val: SnapshotGeneratedEvent;
} | {
    readonly tag: 'handoff-initiated';
    readonly val: HandoffInitiatedEvent;
} | {
    readonly tag: 'destination-accepted';
    readonly val: DestinationAcceptedEvent;
} | {
    readonly tag: 'source-fenced';
    readonly val: SourceFencedEvent;
} | {
    readonly tag: 'destination-activated';
    readonly val: DestinationActivatedEvent;
} | {
    readonly tag: 'resource-rebound';
    readonly val: ResourceReboundEvent;
} | {
    readonly tag: 'effect-reconciled';
    readonly val: EffectReconciledEvent;
} | {
    readonly tag: 'migration-rejected';
    readonly val: MigrationRejectedEvent;
};
/** The three ops the profile understands. See `wasmos:continuity/kv`. */
type ContinuityKvOpKind = {
    readonly tag: 'get';
    readonly val: ContinuityKvGetArgs;
} | {
    readonly tag: 'put';
    readonly val: ContinuityKvPutArgs;
} | {
    readonly tag: 'delete';
    readonly val: ContinuityKvDeleteArgs;
};
interface ContinuityKvGetArgs {
    readonly namespace: string;
    readonly key: string;
}
interface ContinuityKvPutArgs {
    readonly namespace: string;
    readonly key: string;
    readonly value: Uint8Array;
}
interface ContinuityKvDeleteArgs {
    readonly namespace: string;
    readonly key: string;
}
/**
 * One request against the store. `id` is the reconciliation handle
 * — stable across the caller's retries; the profile journals this
 * and answers replays without re-mutating.
 */
interface ContinuityKvOp {
    readonly id: string;
    readonly idempotencyKey: string | undefined;
    readonly kind: ContinuityKvOpKind;
}
interface ContinuityKvCommitted {
    readonly previous: Uint8Array | undefined;
}
interface ContinuityKvRejected {
    readonly reason: string;
}
/** Outcome the profile records for a `ContinuityKvOp`. Shape parity with `KvOpOutcome`. */
type ContinuityKvOpOutcome = {
    readonly tag: 'committed';
    readonly val: ContinuityKvCommitted;
} | {
    readonly tag: 'rejected';
    readonly val: ContinuityKvRejected;
} | {
    readonly tag: 'uncertain';
};
/**
 * Errors surfaced by the continuity-KV profile. Narrower than the
 * host primitive's error surface — a `key-not-found` from the
 * primitive maps to `kv-op-outcome::committed { previous: none }`
 * at this layer (a legitimate outcome, not an error).
 */
type ContinuityKvError = {
    readonly tag: 'unknown-namespace';
    readonly val: string;
} | {
    readonly tag: 'internal';
    readonly val: string;
};
type ContinuityKvResult<T> = {
    readonly tag: 'ok';
    readonly val: T;
} | {
    readonly tag: 'err';
    readonly val: ContinuityKvError;
};
type ContinuityKvUnitResult = {
    readonly tag: 'ok';
} | {
    readonly tag: 'err';
    readonly val: ContinuityKvError;
};

/**
 * Source-fencing state machine for the WasmOS continuity substrate.
 *
 * TypeScript port of the Rust `FenceGuard` in
 * `wasm-continuity/crates/wasm-continuity-fencing/src/lib.rs`. Same
 * state machine, same invariants — enforces §8's "never two
 * simultaneously authoritative instances after migration" by
 * tracking a per-workload fence state (`Active → Quiescing → Fenced`)
 * that the guest consults via `verifyActive` before every mutation.
 *
 * ## Concurrency model
 *
 * The Rust guard wraps its state in `Arc<Mutex<...>>` because Rust
 * substrates run on multi-threaded runtimes. JavaScript is
 * single-threaded per event loop, so no mutex is needed — the class
 * is a plain object mutated in place. Multiple holders across
 * modules share the same instance by passing the same reference
 * around; there is no `Clone` operation because JS references are
 * already shareable.
 *
 * If a future host lifts wasmos into a Worker + main-thread split
 * where both threads drive the same fence (unlikely — the fence
 * lives on the wasm side), a SharedArrayBuffer-backed variant would
 * land here as a sibling class.
 *
 * ## When the substrate emits `SourceFenced`
 *
 * When [`commitFence`](FenceGuard.commitFence) returns without
 * throwing, the substrate driving this guard is responsible for
 * emitting the `SourceFenced` audit event via
 * `SubstrateProtocol.emitAuditEvent`. This module deliberately does
 * not depend on the audit sink and does not emit audit traffic
 * itself — matches the Rust crate's separation of concerns.
 */

/**
 * The three states a workload's local authority can be in.
 *
 * `Active` is the normal running state. `Quiescing` means the
 * substrate has requested a freeze — no new mutations are allowed,
 * but the freeze itself may still be aborted (transport failure,
 * destination rejection), in which case the guard returns to
 * `Active`. `Fenced` is terminal: the destination has activated,
 * this instance has released authority, and every subsequent
 * mutation-check must fail.
 */
type FenceState = {
    readonly tag: 'active';
    readonly generation: Generation;
} | {
    readonly tag: 'quiescing';
    readonly sinceGeneration: Generation;
} | {
    readonly tag: 'fenced';
    readonly atGeneration: Generation;
};
/**
 * Reasons a fence operation refused a caller. Mirrors Rust's
 * `FenceError` variant-for-variant. Represented as a class so
 * `instanceof` narrowing works alongside the discriminant.
 */
declare class FenceError extends Error {
    readonly info: {
        readonly kind: 'quiescing';
        readonly sinceGeneration: Generation;
    } | {
        readonly kind: 'fenced';
        readonly atGeneration: Generation;
    } | {
        readonly kind: 'invalid-transition';
        readonly from: FenceState;
        readonly to: 'quiesce' | 'resume' | 'commit-fence';
    };
    constructor(info: {
        kind: 'quiescing';
        sinceGeneration: Generation;
    } | {
        kind: 'fenced';
        atGeneration: Generation;
    } | {
        kind: 'invalid-transition';
        from: FenceState;
        to: 'quiesce' | 'resume' | 'commit-fence';
    });
    private static message;
}
/**
 * Shared fence guard. Multiple holders across the substrate and the
 * guest share the same instance by holding the same reference — JS
 * has no `Clone` because references are already shareable, in
 * contrast to Rust's `Arc<Mutex<...>>` wrapper.
 *
 * State transitions:
 *
 * ```text
 *   Active(gen) --quiesce()--> Quiescing(gen)
 *   Quiescing(gen) --resume()--> Active(gen)
 *   Quiescing(gen) --commit_fence()--> Fenced(gen)
 *   Fenced(gen) is terminal.
 * ```
 *
 * `verifyActive()` returns the current active generation, or throws
 * a [`FenceError`] describing why the mutation must not proceed.
 * All other transitions throw [`FenceError`] with a
 * `invalid-transition` payload when called from the wrong state.
 */
declare class FenceGuard {
    private state;
    private readonly _workloadId;
    /**
     * Construct a fresh guard in the [`active`] state at `generation`.
     */
    constructor(workloadId: WorkloadId, generation: Generation);
    /** The workload this guard belongs to. Stable across every transition. */
    workloadId(): WorkloadId;
    /** Current state. Cheap snapshot — the returned value is not live-updated. */
    currentState(): FenceState;
    /**
     * `Active → Quiescing`. Called by the substrate at the start of
     * freeze. Any other starting state throws an `invalid-transition`
     * [`FenceError`].
     */
    quiesce(): void;
    /**
     * `Quiescing → Active`. Called by the substrate when a handoff
     * aborts before commit (transport failure, destination rejection).
     * Any other starting state throws an `invalid-transition`
     * [`FenceError`].
     */
    resume(): void;
    /**
     * `Quiescing → Fenced`. Called by the substrate on receipt of the
     * destination's activation ack. The generation carried in `Fenced`
     * is the CURRENT generation (the one the source held) — the
     * destination's activated generation is `source + 1` and lives on
     * the destination's own guard, not this one. Any other starting
     * state throws an `invalid-transition` [`FenceError`].
     *
     * On success the caller (SubstrateProtocol) is responsible for
     * emitting the `SourceFenced` audit event; this class deliberately
     * has no coupling to the audit sink.
     */
    commitFence(): void;
    /**
     * Called by the workload before every mutation. Returns the
     * current active generation on success, or throws a [`FenceError`]
     * describing why the mutation must not proceed.
     *
     * Never returns `invalid-transition` — that variant is reserved
     * for transition attempts, not query attempts.
     */
    verifyActive(): Generation;
}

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
/**
 * Committed-arm payload for [`KvOpOutcome`]. `previous` is the value
 * observed before the operation, or `undefined` for a miss.
 */
interface KvCommittedOutcome {
    readonly previous: Uint8Array | undefined;
}
/** Rejected-arm payload for [`KvOpOutcome`]. Reserved for future policy paths. */
interface KvRejectedOutcome {
    readonly reason: string;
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
type KvOpOutcome = {
    readonly tag: 'committed';
    readonly val: KvCommittedOutcome;
} | {
    readonly tag: 'rejected';
    readonly val: KvRejectedOutcome;
} | {
    readonly tag: 'uncertain';
};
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
type KvError = {
    readonly tag: 'unknown-namespace';
    readonly val: string;
} | {
    readonly tag: 'key-not-found';
    readonly val: string;
} | {
    readonly tag: 'internal';
    readonly val: string;
};
/**
 * WIT `result<T, E>` shape as jco / wit-js-bindgen emit it on the JS
 * side: `{ tag: 'ok', val: T } | { tag: 'err', val: E }`. Matches
 * marshal.ts's `cv-result-ok` / `cv-result-err` wrap heuristic.
 *
 * Reused for continuity types via the alias in `continuity-types.ts`.
 */
type KvResult<T> = {
    readonly tag: 'ok';
    readonly val: T;
} | {
    readonly tag: 'err';
    readonly val: KvError;
};
/** Shorthand for the very common `result<_, kv-error>` case. */
type KvUnitResult = {
    readonly tag: 'ok';
} | {
    readonly tag: 'err';
    readonly val: KvError;
};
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
interface KvSnapshotPayload {
    readonly version: 1;
    /** namespace name → key → value bytes as a plain number array. */
    readonly namespaces: Record<string, Record<string, number[]>>;
    /** operation-id → recorded outcome. Uint8Array previous encoded as number arrays. */
    readonly journal: Record<string, KvSnapshotJournalOutcome>;
    /** insertion order of operation-ids so a restore preserves it. */
    readonly opOrder: readonly string[];
}
/**
 * Journal-side shape of a recorded outcome. `previous` is a number
 * array (JSON-friendly) rather than a Uint8Array to keep the
 * snapshot payload directly `JSON.stringify`-able.
 */
type KvSnapshotJournalOutcome = {
    readonly tag: 'committed';
    readonly previous: number[] | null;
} | {
    readonly tag: 'rejected';
    readonly reason: string;
} | {
    readonly tag: 'uncertain';
};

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

/** Committed-outcome builder — jco variant shape. */
declare function committed(previous: Uint8Array | undefined): KvOpOutcome;
/** Rejected-outcome builder — jco variant shape. Reserved for policy paths. */
declare function rejected(reason: string): KvOpOutcome;
/** Uncertain-outcome sentinel — the `Indeterminate` effect-status producer. */
declare const uncertain: KvOpOutcome;
/** unknown-namespace error builder. */
declare function unknownNamespaceError(name: string): KvError;
/** internal-error builder — free-form diagnostic. */
declare function internalError(message: string): KvError;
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
type KvFailurePoint = 'before-commit' | 'after-commit-before-ack';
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
declare class KvProtocol {
    private readonly namespaces;
    private readonly journal;
    private readonly opOrder;
    private armedFailure;
    /**
     * Declare a namespace. Idempotent — redeclaring is a no-op
     * (matches the WIT contract).
     */
    createNamespace(namespace: string): KvUnitResult;
    /**
     * Read `key` from `namespace`. The `operationId` is journalled so
     * a replay returns the same recorded outcome; reads are journalled
     * so a caller can reconcile a `get` whose response was lost.
     * `idempotencyKey` is opaque metadata echoed into the journal for
     * profile-layer bookkeeping (currently unused by the primitive).
     */
    get(namespace: string, key: string, operationId: string, idempotencyKey?: string): KvResult<KvOpOutcome>;
    /**
     * Write `value` at `key` in `namespace`. Returns the previous
     * value under `committed.previous` (or `undefined` if the key was
     * unset). Value bytes are copied on ingress so the caller can
     * reuse / mutate their buffer freely.
     */
    put(namespace: string, key: string, value: Uint8Array, operationId: string, idempotencyKey?: string): KvResult<KvOpOutcome>;
    /**
     * Delete `key` from `namespace`. Returns the removed value under
     * `committed.previous` (or `undefined` if the key was unset).
     */
    delete(namespace: string, key: string, operationId: string, idempotencyKey?: string): KvResult<KvOpOutcome>;
    /**
     * Look up the recorded outcome of a previously-issued operation
     * by `operationId`. Returns `undefined` if the host has no record
     * of that id — either it was never issued or the journal has been
     * pruned. Used by profile code to reconcile
     * `effect-status::indeterminate` after a handoff.
     */
    lookupOp(operationId: string): KvOpOutcome | undefined;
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
    snapshotNamespace(namespace: string): KvResult<Uint8Array>;
    /**
     * Restore `namespace` from `snapshot` bytes previously produced by
     * `snapshotNamespace`. Overwrites any existing data + journal for
     * the entire store (see snapshotNamespace's namespace-scoping note).
     *
     * Returns `internal` error if the bytes aren't valid UTF-8 JSON,
     * don't match the [`KvSnapshotPayload`] shape, or reference a
     * `version` this host does not recognise.
     */
    restoreNamespace(namespace: string, snapshot: Uint8Array): KvUnitResult;
    /**
     * Arm the next mutating [`get`](Self::get) / [`put`](Self::put) /
     * [`delete`](Self::delete) call to simulate a failure at `point`.
     * Consumed on use; replays that hit the journal do not consume it.
     */
    injectFailure(point: KvFailurePoint): void;
    /** Op ids in the order they were first applied. Test / reconciliation aid. */
    journalIds(): string[];
    /**
     * Shared entry point for the three mutating verbs. Handles the
     * journal short-circuit, namespace-existence check, and armed
     * failure injection — the caller's closure is only invoked when
     * the store is about to be consulted / mutated.
     */
    private applyMutation;
}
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
declare function makeKvImports(protocol: KvProtocol): Record<string, unknown>;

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

/**
 * Options for constructing a [`SubstrateProtocol`].
 */
interface SubstrateProtocolOptions {
    /**
     * The fence guard `verifyActive` consults. Callers typically
     * share a single guard across the substrate driver and the
     * guest-facing host bindings; pass the same reference to both.
     */
    readonly fence: FenceGuard;
    /**
     * Optional forwarding hook for `emit-audit-event`. If set, every
     * event is BOTH pushed onto the in-memory `auditLog` AND passed
     * to this callback synchronously (fire-and-forget from the
     * substrate's perspective, matching the WIT contract). Callbacks
     * that throw are caught and swallowed — the audit path must
     * never fail the guest's mutation.
     */
    readonly onAuditEvent?: (event: ContinuityEvent) => void;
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
declare class SubstrateProtocol {
    private readonly fence;
    private readonly onAudit;
    private readonly _auditLog;
    constructor(options: SubstrateProtocolOptions);
    /**
     * Live view of the audit-event log. Mutations by the substrate
     * driver (`.length = 0` to clear between tests) are visible to
     * every holder because this returns the backing array itself.
     * Test callers that want an immutable snapshot should `slice()`.
     */
    get auditLog(): readonly ContinuityEvent[];
    /** Fence guard the protocol consults. Exposed so tests can drive transitions. */
    get fenceGuard(): FenceGuard;
    /**
     * `emit-audit-event(event)` — WIT signature is void (fire-and-forget).
     * Pushes the event into the in-memory log and forwards to
     * `onAuditEvent` if configured. Forwarder throws are swallowed so
     * the guest never observes an audit-path failure.
     */
    emitAuditEvent(event: ContinuityEvent): void;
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
    verifyActive(): ContinuityResult<Generation>;
}
/**
 * Options for constructing a [`ContinuityKvProtocol`].
 */
interface ContinuityKvProtocolOptions {
    /**
     * The Layer-1 KV primitive to delegate to. Kept as a dependency
     * (not composed) so callers can share the same store across the
     * primitive binding (`wasmos:host/kv`) and the profile binding
     * (`wasmos:continuity/kv`) — a real deployment often exposes
     * both interfaces to the guest and the two views must see the
     * same data / journal.
     */
    readonly kv: KvProtocol;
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
declare class ContinuityKvProtocol {
    private readonly kv;
    constructor(options: ContinuityKvProtocolOptions);
    /**
     * `create-namespace(namespace) -> result<_, kv-error>`.
     *
     * Delegates to the primitive. Primitive-level errors are re-tagged
     * into the profile's narrower `ContinuityKvError` variant.
     */
    createNamespace(namespace: string): ContinuityKvUnitResult;
    /**
     * `apply(op) -> result<kv-op-outcome, kv-error>`.
     *
     * Journalled by the primitive — replays of a previously-seen
     * `op.id` return the recorded outcome without re-mutating.
     */
    apply(op: ContinuityKvOp): ContinuityKvResult<ContinuityKvOpOutcome>;
    /**
     * `lookup-op(op-id) -> option<kv-op-outcome>`.
     *
     * `undefined` maps to WIT `option::none`; a recorded outcome maps
     * to `option::some(kv-op-outcome)` after re-tagging through the
     * profile's variant surface.
     */
    lookupOp(opId: string): ContinuityKvOpOutcome | undefined;
}
/**
 * Build the `wasmos:continuity/substrate` import bundle backed by
 * `protocol`. Function names are kebab-case per the WIT convention.
 */
declare function makeSubstrateImports(protocol: SubstrateProtocol): Record<string, unknown>;
/**
 * Build the `wasmos:continuity/kv` import bundle backed by `protocol`.
 * Function names are kebab-case per the WIT convention.
 */
declare function makeContinuityKvImports(protocol: ContinuityKvProtocol): Record<string, unknown>;

export { type ReplayPolicy as $, type FenceState as A, type FreezeRequestedEvent as B, ContinuityKvProtocol as C, type DestinationAcceptedEvent as D, type EffectReconciledEvent as E, FenceGuard as F, type Generation as G, type GenerationRegressionInfo as H, type HandoffInitiatedEvent as I, type Integrity as J, KvProtocol as K, type KvCommittedOutcome as L, type KvError as M, type KvFailurePoint as N, type KvOpOutcome as O, type KvRejectedOutcome as P, type KvResult as Q, type KvSnapshotJournalOutcome as R, SubstrateProtocol as S, type KvSnapshotPayload as T, type KvUnitResult as U, type LogicalEncoding as V, type WorkloadId as W, type LogicalState as X, type MigrationRejectedEvent as Y, type ProfileVersion as Z, type ReconciliationOutcome as _, type CapabilityRequirement as a, type ResourceReboundEvent as a0, type ResourceState as a1, type SafePointReachedEvent as a2, type SnapshotGeneratedEvent as a3, type SourceFencedEvent as a4, type SubstrateProtocolOptions as a5, type UnsupportedVersionInfo as a6, committed as a7, internalError as a8, makeContinuityKvImports as a9, makeKvImports as aa, makeSubstrateImports as ab, rejected as ac, uncertain as ad, unknownNamespaceError as ae, type CompatibilityRequirement as b, type ComponentDigest as c, type ComponentIdentity as d, type ContinuityEnvelope as e, type ContinuityError as f, type ContinuityEvent as g, type ContinuityKvCommitted as h, type ContinuityKvDeleteArgs as i, type ContinuityKvError as j, type ContinuityKvGetArgs as k, type ContinuityKvOp as l, type ContinuityKvOpKind as m, type ContinuityKvOpOutcome as n, type ContinuityKvProtocolOptions as o, type ContinuityKvPutArgs as p, type ContinuityKvRejected as q, type ContinuityKvResult as r, type ContinuityKvUnitResult as s, type ContinuityResult as t, type DestinationActivatedEvent as u, type Disposition as v, type EffectState as w, type EffectStatus as x, type EnvelopeBody as y, FenceError as z };
