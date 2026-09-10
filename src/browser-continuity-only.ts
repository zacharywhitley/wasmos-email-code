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

// -----------------------------------------------------------------------------
// Fence guard — source-fencing state machine.
// -----------------------------------------------------------------------------

export {
  FenceError,
  FenceGuard,
  type FenceState,
} from './continuity-fence.js'

// -----------------------------------------------------------------------------
// KV Layer-1 primitive.
// -----------------------------------------------------------------------------

export {
  KvProtocol,
  committed,
  internalError,
  makeKvImports,
  rejected,
  uncertain,
  unknownNamespaceError,
  type KvCommittedOutcome,
  type KvError,
  type KvFailurePoint,
  type KvOpOutcome,
  type KvRejectedOutcome,
  type KvResult,
  type KvSnapshotJournalOutcome,
  type KvSnapshotPayload,
  type KvUnitResult,
} from './kv-protocol.js'

// -----------------------------------------------------------------------------
// Continuity Layer-2 profile + substrate.
// -----------------------------------------------------------------------------

export {
  ContinuityKvProtocol,
  SubstrateProtocol,
  makeContinuityKvImports,
  makeSubstrateImports,
  type ContinuityKvProtocolOptions,
  type SubstrateProtocolOptions,
} from './continuity-protocol.js'

// -----------------------------------------------------------------------------
// Type surface — every WIT-shape a consumer might want to name.
// -----------------------------------------------------------------------------

export type * from './continuity-types.js'
export type * from './kv-types.js'

// -----------------------------------------------------------------------------
// Convenience factories.
// -----------------------------------------------------------------------------

export { makeInMemoryKvForBrowser } from './kv-browser.js'
export { makeContinuityBundleForBrowser } from './continuity-browser.js'

// -----------------------------------------------------------------------------
// `makeContinuityOnlyImports` — narrowly-scoped imports bag.
// -----------------------------------------------------------------------------

import {
  KvProtocol,
  makeKvImports as _makeKvImports,
} from './kv-protocol.js'
import {
  ContinuityKvProtocol,
  SubstrateProtocol,
  makeContinuityKvImports as _makeContinuityKvImports,
  makeSubstrateImports as _makeSubstrateImports,
} from './continuity-protocol.js'
import { FenceGuard } from './continuity-fence.js'
import type { Generation, WorkloadId } from './continuity-types.js'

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
export interface MakeContinuityOnlyImportsOptions {
  /** Fence guard identity. Zero-valued placeholder if omitted. */
  readonly workloadId?: WorkloadId
  /** Starting generation for the fence. Zero-valued placeholder if omitted. */
  readonly generation?: Generation
  /**
   * Layer-1 KV backend to share between the primitive (`wasmos:host/kv`)
   * and the profile (`wasmos:continuity/kv`). A fresh in-memory
   * `KvProtocol` is constructed when omitted; callers can retrieve it
   * via the returned `kvProtocol` handle to drive snapshots or inject
   * failures.
   */
  readonly kv?: KvProtocol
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
export interface ContinuityOnlyImports {
  readonly fence: FenceGuard
  readonly substrate: SubstrateProtocol
  readonly kv: KvProtocol
  readonly kvProtocol: ContinuityKvProtocol
  readonly imports: Record<string, Record<string, unknown>>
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
export function makeContinuityOnlyImports(
  options: MakeContinuityOnlyImportsOptions = {},
): ContinuityOnlyImports {
  const workloadId: WorkloadId = options.workloadId ?? { high: 0n, low: 0n }
  const generation: Generation = options.generation ?? { value: 0n }
  const kv = options.kv ?? new KvProtocol()
  const fence = new FenceGuard(workloadId, generation)
  const substrate = new SubstrateProtocol({ fence })
  const kvProtocol = new ContinuityKvProtocol({ kv })
  return {
    fence,
    substrate,
    kv,
    kvProtocol,
    imports: {
      'wasmos:host/kv': _makeKvImports(kv),
      'wasmos:continuity/substrate': _makeSubstrateImports(substrate),
      'wasmos:continuity/kv': _makeContinuityKvImports(kvProtocol),
    },
  }
}
