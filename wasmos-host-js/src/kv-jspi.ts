/**
 * JSPI-environment factory for the `wasmos:host/kv` binding.
 *
 * `wasmos:host/kv` is a purely-sync interface (no async I/O — the
 * store is an in-memory Map<>), so there is no analogue to the
 * JSPI wrapping the http / websocket transports need. The JSPI
 * entry exists solely for symmetry with `@tegmentum/wasmos-host-js/jspi`
 * so a consumer wiring the JSPI bundle for HTTP can pull KV from
 * the same subpath.
 *
 * The bundle keys and marshaling shape are identical across every
 * environment — jco / wit-js-bindgen produce sync bindings for KV
 * regardless of transpile flags, so no `WebAssembly.Suspending` wrap
 * is required. If a future async KV variant is introduced (large
 * values, streaming, remote-KV bridge) it would land as a distinct
 * capability sibling and get its own JSPI shape here.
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
 * return both the `KvProtocol` handle and the import bundle. Same
 * body as the browser / node convenience factories — kept per-file
 * for symmetry with the sibling entry points.
 */
export function makeInMemoryKvForJspi(): {
  readonly protocol: KvProtocol
  readonly imports: Record<string, unknown>
} {
  const protocol = new KvProtocol()
  return { protocol, imports: makeKvImports(protocol) }
}
