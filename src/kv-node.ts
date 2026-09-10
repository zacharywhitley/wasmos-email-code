/**
 * Node-environment factory for the `wasmos:host/kv` binding.
 *
 * As with `kv-browser.ts`, the in-memory reference implementation
 * has no platform surface to reach for on any specific runtime, so
 * this module is a thin pass-through that exposes the shared
 * `KvProtocol` under a Node-labelled entrypoint. Kept separate from
 * the browser / jspi modules for file-layout parity with the http-*
 * / websocket-* families.
 *
 * ## When to reach for a Node-specific KV backend
 *
 * A durable-KV backend (RocksDB, LMDB) would slot in here as an
 * alternate factory. For the phase-4 handoff demo the in-memory
 * default suffices — snapshots move state across the boundary, no
 * persistent local store required.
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
 * return both the `KvProtocol` handle and the import bundle. Mirrors
 * `makeInMemoryKvForBrowser` — different name so IDE completion
 * makes the intended platform obvious even though the body is
 * identical.
 */
export function makeInMemoryKvForNode(): {
  readonly protocol: KvProtocol
  readonly imports: Record<string, unknown>
} {
  const protocol = new KvProtocol()
  return { protocol, imports: makeKvImports(protocol) }
}
