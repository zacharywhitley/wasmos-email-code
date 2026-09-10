/**
 * Node-environment factory for the `wasmos:continuity/*` bindings.
 *
 * Body-identical to `continuity-browser.ts` — the in-memory
 * continuity implementation has no platform-specific surface to
 * reach for on either runtime, so this file is a thin factory
 * wrapping the runtime-agnostic classes for file-layout parity
 * with the http-* / websocket-* / kv-* families. Function names
 * carry the `-ForNode` suffix so IDE completion makes the intended
 * platform obvious even though the implementation is shared.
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
 * Convenience one-shot for Node hosts. Same body as the browser /
 * jspi variants; the platform-suffixed name keeps ambiguity out of
 * caller code.
 */
export function makeContinuityBundleForNode(options: {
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
