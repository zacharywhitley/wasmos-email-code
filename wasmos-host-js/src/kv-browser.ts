/**
 * Browser-environment factory for the `wasmos:host/kv` binding.
 *
 * The in-memory reference implementation in `kv-protocol.ts` has no
 * platform surface it can reach for (no `SharedArrayBuffer`, no
 * `fetch`, no `WebSocket`), so the browser factory is a thin
 * pass-through that constructs a fresh `KvProtocol` and returns the
 * same import bundle every other environment produces. Kept as a
 * separate module for file-layout parity with the http-* / websocket-*
 * families so consumers reaching for `@tegmentum/wasmos-host-js/browser`
 * get the same shape.
 *
 * ## When to reach for a browser-specific KV backend
 *
 * Nothing today. A future browser-specialised backend (IndexedDB for
 * persistence across page loads; OPFS for streaming large values)
 * would land here as an alternate factory alongside `makeInMemoryKv`.
 * The in-memory default is enough for the phase-4 handoff demo where
 * the substrate carries state via snapshot bytes across a page
 * reload.
 */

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

import { KvProtocol, makeKvImports } from './kv-protocol.js'

/**
 * Convenience one-shot: construct a fresh in-memory KV backend and
 * return both the `KvProtocol` handle (so callers can drive it from
 * JS — inject failures, take snapshots) and the import bundle to
 * plug into the outer imports object under the `wasmos:host/kv` key.
 */
export function makeInMemoryKvForBrowser(): {
  readonly protocol: KvProtocol
  readonly imports: Record<string, unknown>
} {
  const protocol = new KvProtocol()
  return { protocol, imports: makeKvImports(protocol) }
}
