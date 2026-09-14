/**
 * Browser-environment factory for the `wasmos:continuity/*` bindings.
 *
 * The `SubstrateProtocol` / `ContinuityKvProtocol` implementations
 * in `continuity-protocol.ts` are runtime-agnostic — they only touch
 * in-memory state and delegate storage to an injected `KvProtocol`
 * / `FenceGuard`. There is no browser-specific surface (no
 * `SharedArrayBuffer` proxy, no DOM API) that would motivate a
 * separate implementation, so this module is a thin pass-through
 * kept for file-layout parity with the http-* / websocket-* /
 * kv-* families.
 *
 * ## What a browser-specific continuity backend would add
 *
 * A future page-persistence variant (localStorage / IndexedDB
 * echoing the fence state and audit log across reloads) would land
 * here as an alternate factory. Not required for the phase-4
 * handoff demo — the substrate carries state via snapshot bytes.
 */

export {
  ContinuityKvProtocol,
  SubstrateProtocol,
  makeContinuityKvImports,
  makeSubstrateImports,
  type ContinuityKvProtocolOptions,
  type SubstrateProtocolOptions,
} from './continuity-protocol.js'

export { FenceError, FenceGuard, type FenceState } from './continuity-fence.js'

export type * from './continuity-types.js'

import type { KvProtocol } from './kv-protocol.js'
import type { Generation, WorkloadId } from './continuity-types.js'
import { FenceGuard } from './continuity-fence.js'
import {
  ContinuityKvProtocol,
  SubstrateProtocol,
  makeContinuityKvImports,
  makeSubstrateImports,
} from './continuity-protocol.js'

/**
 * Convenience one-shot: construct a fresh `FenceGuard` +
 * `SubstrateProtocol` + `ContinuityKvProtocol` set for a browser
 * host, and return every handle plus the two import bundles.
 * Callers who need finer control (e.g. shared fence guard across
 * multiple substrate registrations) should reach for the classes
 * directly.
 */
export function makeContinuityBundleForBrowser(options: {
  readonly workloadId: WorkloadId
  readonly generation: Generation
  readonly kv: KvProtocol
}): {
  readonly fence: FenceGuard
  readonly substrate: SubstrateProtocol
  readonly kvProtocol: ContinuityKvProtocol
  readonly substrateImports: Record<string, unknown>
  readonly kvImports: Record<string, unknown>
} {
  const fence = new FenceGuard(options.workloadId, options.generation)
  const substrate = new SubstrateProtocol({ fence })
  const kvProtocol = new ContinuityKvProtocol({ kv: options.kv })
  return {
    fence,
    substrate,
    kvProtocol,
    substrateImports: makeSubstrateImports(substrate),
    kvImports: makeContinuityKvImports(kvProtocol),
  }
}
