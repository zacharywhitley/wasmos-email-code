/**
 * JSPI-environment factory for the `wasmos:continuity/*` bindings.
 *
 * Both continuity interfaces (`substrate`, `kv`) are purely sync —
 * no async I/O sits behind any host method, so no
 * `WebAssembly.Suspending` wrap is required. The JSPI entry exists
 * only for symmetry with `@tegmentum/wasmos-host-js/jspi` so a
 * consumer wiring the JSPI bundle for HTTP / WebSocket can pull
 * continuity from the same subpath.
 *
 * If a future continuity variant introduces an async host method
 * (e.g. a persistence-backed audit sink) it would land as a
 * distinct capability sibling and take a JSPI shape at that seam;
 * today the two share the same body as the browser / node
 * factories.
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
 * Convenience one-shot for JSPI hosts. Same body as the browser /
 * node variants; the platform-suffixed name keeps ambiguity out of
 * caller code even though the underlying protocol is transport-
 * independent.
 */
export function makeContinuityBundleForJspi(options: {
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
