import { F as FenceGuard, S as SubstrateProtocol, K as KvProtocol, C as ContinuityKvProtocol, W as WorkloadId, G as Generation } from './continuity-protocol-Bp5l414y.js';
export { a as CapabilityRequirement, b as CompatibilityRequirement, c as ComponentDigest, d as ComponentIdentity, e as ContinuityEnvelope, f as ContinuityError, g as ContinuityEvent, h as ContinuityKvCommitted, i as ContinuityKvDeleteArgs, j as ContinuityKvError, k as ContinuityKvGetArgs, l as ContinuityKvOp, m as ContinuityKvOpKind, n as ContinuityKvOpOutcome, o as ContinuityKvProtocolOptions, p as ContinuityKvPutArgs, q as ContinuityKvRejected, r as ContinuityKvResult, s as ContinuityKvUnitResult, t as ContinuityResult, D as DestinationAcceptedEvent, u as DestinationActivatedEvent, v as Disposition, E as EffectReconciledEvent, w as EffectState, x as EffectStatus, y as EnvelopeBody, z as FenceError, A as FenceState, B as FreezeRequestedEvent, H as GenerationRegressionInfo, I as HandoffInitiatedEvent, J as Integrity, L as KvCommittedOutcome, M as KvError, N as KvFailurePoint, O as KvOpOutcome, P as KvRejectedOutcome, Q as KvResult, R as KvSnapshotJournalOutcome, T as KvSnapshotPayload, U as KvUnitResult, V as LogicalEncoding, X as LogicalState, Y as MigrationRejectedEvent, Z as ProfileVersion, _ as ReconciliationOutcome, $ as ReplayPolicy, a0 as ResourceReboundEvent, a1 as ResourceState, a2 as SafePointReachedEvent, a3 as SnapshotGeneratedEvent, a4 as SourceFencedEvent, a5 as SubstrateProtocolOptions, a6 as UnsupportedVersionInfo, a7 as committed, a8 as internalError, a9 as makeContinuityKvImports, aa as makeKvImports, ab as makeSubstrateImports, ac as rejected, ad as uncertain, ae as unknownNamespaceError } from './continuity-protocol-Bp5l414y.js';
export { m as makeContinuityBundleForBrowser, a as makeInMemoryKvForBrowser } from './continuity-browser-D4qclsdv.js';

/**
 * Narrow browser subpath — continuity + KV surface only.
 *
 * Consumers reach this via
 * `@tegmentum/wasmos-host-js/browser/continuity-only`. It exposes the
 * subset of the browser entry that a nested-component embedder needs
 * to (a) hold a source-fence, (b) implement the substrate + KV WIT
 * contracts, and (c) wire either a jco-shape imports bag or the
 * wit-js-bindgen runtime-guest pattern for `wasmos:host/kv`,
 * `wasmos:continuity/substrate`, and `wasmos:continuity/kv`.
 *
 * ## What this subpath deliberately omits
 *
 * The full `/browser` entry re-exports `KvProtocol`, `FenceGuard` and
 * friends by pulling them through `host-js.ts`. `host-js.ts` in turn
 * imports `caps.ts` (for `ComponentLinker.grantCap`), and `caps.ts`
 * statically imports from `@tegmentum/wasi-polyfill/wasip2` plus four
 * plugin subpaths. A bundler following the static import chain from
 * `/browser` therefore has to include the wasi-polyfill surface —
 * roughly 700 KB after the browser fixture chain adds
 * `@bytecodealliance/jco` fallbacks it never reaches — even for
 * embedders that only care about the continuity + KV wiring.
 *
 * This subpath fixes that by importing the classes DIRECTLY from
 * `continuity-fence.ts`, `continuity-protocol.ts`, and
 * `kv-protocol.ts` (plus the browser convenience factories in
 * `continuity-browser.ts` / `kv-browser.ts`). None of those files
 * import `host-js.ts` or `caps.ts`, so the resulting bundle skips the
 * `ComponentLinker` + wasi-plumbing chunks entirely.
 *
 * If you also need the `ComponentLinker` / `makeHostJsImports`
 * surface (i.e. the outer composed-component loader), use the full
 * `@tegmentum/wasmos-host-js/browser` entry instead.
 */

/**
 * Inputs for [`makeContinuityOnlyImports`].
 *
 * Every field is optional — omitting `workloadId` / `generation`
 * yields a zero-valued placeholder (matching the pattern in
 * `host-js.ts`'s default substrate). Omitting `kv` constructs a fresh
 * in-memory `KvProtocol`. Callers running a real workload SHOULD pass
 * a stable `workloadId` and `generation`, and typically share the
 * `KvProtocol` with any other subsystem that also touches the store.
 */
interface MakeContinuityOnlyImportsOptions {
    /** Fence guard identity. Zero-valued placeholder if omitted. */
    readonly workloadId?: WorkloadId;
    /** Starting generation for the fence. Zero-valued placeholder if omitted. */
    readonly generation?: Generation;
    /**
     * Layer-1 KV backend to share between the primitive (`wasmos:host/kv`)
     * and the profile (`wasmos:continuity/kv`). A fresh in-memory
     * `KvProtocol` is constructed when omitted; callers can retrieve it
     * via the returned `kvProtocol` handle to drive snapshots or inject
     * failures.
     */
    readonly kv?: KvProtocol;
}
/**
 * Outputs of [`makeContinuityOnlyImports`].
 *
 * `imports` is the object ready to merge into a jco-shape imports bag
 * or hand to a wit-js-bindgen runtime-guest constructor: three keys,
 * `wasmos:host/kv` + `wasmos:continuity/substrate` +
 * `wasmos:continuity/kv`. The `fence` / `substrate` / `kvProtocol` /
 * `kv` handles are exposed so callers can drive fence transitions,
 * inspect the audit log, and reconcile via `lookupOp` from JS.
 */
interface ContinuityOnlyImports {
    readonly fence: FenceGuard;
    readonly substrate: SubstrateProtocol;
    readonly kv: KvProtocol;
    readonly kvProtocol: ContinuityKvProtocol;
    readonly imports: Record<string, Record<string, unknown>>;
}
/**
 * Build the three continuity-relevant import bundles under their
 * canonical WIT interface keys, backed by a fresh (or caller-supplied)
 * `FenceGuard` / `KvProtocol` / `SubstrateProtocol` /
 * `ContinuityKvProtocol` set.
 *
 * Unlike `makeHostJsImports` in `host-js.ts`, this helper does NOT
 * ship the `host:js/*` bindings (engine / store / component / linker)
 * nor the `wasmos:host/timers` / `wasmos:host/http` /
 * `wasmos:host/websocket` primitives. Consumers whose guest imports
 * any of those need the full `/browser` entry.
 *
 * The `ContinuityKvProtocol` is bound to the SAME `KvProtocol`
 * instance the `wasmos:host/kv` bundle uses, so a guest that touches
 * both interfaces sees a coherent view of the store.
 */
declare function makeContinuityOnlyImports(options?: MakeContinuityOnlyImportsOptions): ContinuityOnlyImports;

export { ContinuityKvProtocol, type ContinuityOnlyImports, FenceGuard, Generation, KvProtocol, type MakeContinuityOnlyImportsOptions, SubstrateProtocol, WorkloadId, makeContinuityOnlyImports };
