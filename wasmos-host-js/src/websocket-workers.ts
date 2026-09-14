/**
 * Cloudflare Workers transport for `wasmos:host/websocket`.
 *
 * Fifth and final backend in the ADR-0007 WebSocket rollout, mirroring
 * the CF-Workers HTTP recipe from `wasmos/docs/http-on-cf-workers.md`.
 * The transport itself is **JSPI** — Workers has no
 * `SharedArrayBuffer` and no nested `Worker` / `worker_threads`, so
 * the SAB path is fundamentally unavailable; the JSPI stack switch is
 * the only viable bridge between the sync-shaped wasm import and the
 * async `new WebSocket(url)` on workerd.
 *
 * Because JSPI is JSPI regardless of runtime, the core plumbing here
 * delegates to `makeJspiWebsocketOpen` from `websocket-jspi.ts`. What
 * this module adds on top is Workers-specific:
 *
 *   1. **Subrequest counting hook.** WebSocket opens count as one
 *      Workers subrequest each (frames flowing on an established
 *      connection do not). Consumers who want to observe budget
 *      consumption pass `onOutgoingSubrequest` — it is invoked once
 *      per successful `open` (after the URL parses and any
 *      `rejectOpen` guard admits it), before the underlying
 *      `WebSocket` constructor fires. The Feb 2026 lift raised the
 *      default cap from 1k to 10k (10M max on paid), so the hook is
 *      primarily observability, not enforcement.
 *   2. **Durable Objects sibling.** `enableWebsocketForDurableObject`
 *      accepts the DO `state` handle so future hibernation-aware
 *      acceptance (`state.acceptWebSocket(ws)`) can slot in beside the
 *      client path without a second option-shape churn. For v1 the DO
 *      handle is stashed and made available on the returned bundle;
 *      server-side accept is out of scope per ADR-0007 §Non-goals.
 *   3. **CPU-time note.** Long-lived idle WebSockets under pure JSPI
 *      keep a wasm stack parked on the JS heap. Workers meters CPU
 *      time, not wall time — an idle parked stack does not accrue CPU
 *      — but the underlying WebSocket connection itself has to live
 *      somewhere. On non-hibernating Workers it costs one request's
 *      lifetime; on Durable Objects with `state.acceptWebSocket()` it
 *      survives isolate eviction. The v1 client transport here does
 *      neither: the connection lives for the invocation. See ADR-0007
 *      §Consequences ("Workers hibernation") for the follow-up path.
 *
 * ## Subtleties beyond standard WebSocket
 *
 *  - **`new WebSocket(url)` in a Workers handler counts as a
 *    subrequest at open time.** Frames sent / received on that
 *    connection do NOT accrue additional subrequests. This is
 *    different from HTTP fetch where every call is a subrequest.
 *  - **`WebSocketPair` is server-side.** workerd exposes a
 *    `WebSocketPair` constructor for accepting incoming upgrades
 *    (`{ 0: client, 1: server } = new WebSocketPair()`, then
 *    `return new Response(null, { status: 101, webSocket: client })`).
 *    That is a distinct API from the outbound-client path this module
 *    drives and is intentionally not exposed — v1 is client-only per
 *    ADR-0007 §Non-goals.
 *  - **Durable Objects hibernation replay.** When a DO wakes up from
 *    hibernation and its previously-accepted WebSockets have queued
 *    messages, workerd replays them in order to the WebSocket
 *    handlers. That replay is a `state.acceptWebSocket` concern
 *    (server-side) — the JSPI client path here holds the connection
 *    on the wasm stack, which cannot survive hibernation and so is
 *    incompatible with DO hibernation for OUTBOUND WebSockets. The
 *    `enableWebsocketForDurableObject` helper documents this and
 *    surfaces the DO `state` for future extension, but does not
 *    change behavior in v1.
 */

import {
  makeHostJsImports,
  type MakeHostJsImportsOptions,
} from './host-js.js'
import {
  makeJspiWebsocketOpen,
  type JspiConnection,
  type WebsocketJspiOptions,
} from './websocket-jspi.js'

/**
 * Options for `enableWebsocketForJspiWorkers`. Extends
 * `WebsocketJspiOptions` with Workers-specific observability.
 */
export interface WebsocketWorkersOptions extends WebsocketJspiOptions {
  /**
   * Optional observer fired once per successful `open` call, before
   * the underlying `WebSocket` constructor runs. Intended for
   * consumers who want to correlate wasm-side WebSocket opens with
   * Workers subrequest budget accounting (a WebSocket open counts as
   * ONE subrequest; frames on the connection are free). The hook is
   * passive — throwing from it aborts the open with the thrown error
   * mapped to `error-category::invalid-argument`.
   *
   * The `rejectOpen` guard from `WebsocketJspiOptions` (if set) runs
   * FIRST and can short-circuit before the subrequest hook fires;
   * conversely a URL that would fail URL parsing never reaches the
   * hook either.
   */
  readonly onOutgoingSubrequest?: (url: string) => void
}

/**
 * Options for `enableWebsocketForDurableObject`. Same as
 * `WebsocketWorkersOptions` — the DO state is passed positionally
 * because it is the primary reason to reach for the DO variant.
 */
export interface WebsocketDurableObjectOptions
  extends WebsocketWorkersOptions {}

/**
 * Minimal duck-typed shape of a Durable Object `state` handle. Only
 * the fields the WebSocket path could touch are named; consumers pass
 * the real `DurableObjectState` from `@cloudflare/workers-types` and
 * TypeScript's structural typing accepts it.
 *
 * Currently unused at runtime — surfaced so v2 server-side / hiber-
 * nation-aware work can wire in without shape churn.
 */
export interface DurableObjectStateLike {
  /**
   * Optional hibernation-aware accept for INCOMING WebSockets (server
   * side). Not called by the v1 client transport; typed here for the
   * future path.
   */
  readonly acceptWebSocket?: (
    ws: unknown,
    tags?: readonly string[],
  ) => void
}

/**
 * Return a `makeHostJsImports`-shaped bundle configured for the
 * Cloudflare Workers WebSocket transport. Uses JSPI under the hood
 * (SAB is unavailable on Workers) — the caller wraps the async
 * `open` in `new WebAssembly.Suspending(...)` before feeding it into
 * the imports bag their wit-js-bindgen consumer bindings expect.
 *
 * Drop-in replacement for `enableWebsocketForJspi` on Workers; the
 * only behavioral additions are subrequest counting via
 * `onOutgoingSubrequest` and the DO-scaffold sibling below.
 */
export function enableWebsocketForJspiWorkers(
  options: WebsocketWorkersOptions = {},
): Record<string, Record<string, unknown>> {
  const open = makeWorkersWebsocketOpen(options)
  const bundleOptions: MakeHostJsImportsOptions = { jspiWebsocket: open }
  return makeHostJsImports(bundleOptions)
}

/**
 * Sibling of `enableWebsocketForJspiWorkers` for Durable Object
 * contexts. Accepts the DO `state` positionally so consumers can wire
 * in without wondering which option slot it goes in; behavior is
 * identical to the plain Workers variant in v1.
 *
 * Reserved for future hibernation-aware server-side acceptance
 * (`state.acceptWebSocket(ws)`) — outbound client WebSockets held on
 * a wasm stack under JSPI cannot survive isolate eviction, so the
 * v1 client transport does not itself opt into hibernation. See
 * ADR-0007 §Consequences ("Workers hibernation") for the follow-up.
 *
 * The `state` handle is stashed on the returned bundle's
 * `wasmos:host/websocket` entry under a non-enumerable `_doState`
 * symbol-keyed slot; adapter-wasm-cm today does not consult it, but
 * that keeps the wire open for later without perturbing the public
 * shape.
 */
export function enableWebsocketForDurableObject(
  state: DurableObjectStateLike,
  options: WebsocketDurableObjectOptions = {},
): Record<string, Record<string, unknown>> {
  const bundle = enableWebsocketForJspiWorkers(options)
  const ws = bundle['wasmos:host/websocket']
  if (ws) {
    Object.defineProperty(ws, DO_STATE_SLOT, {
      value: state,
      enumerable: false,
      writable: false,
      configurable: true,
    })
  }
  return bundle
}

/**
 * Symbol under which `enableWebsocketForDurableObject` stashes the
 * `DurableObjectState` on the returned bundle. Non-enumerable so it
 * doesn't leak into consumer iteration; exported so future
 * hibernation-aware code (adapter-wasm-cm side or a follow-up module
 * here) can look it up without a string collision risk.
 */
export const DO_STATE_SLOT: unique symbol = Symbol.for(
  '@tegmentum/wasmos-host-js/workers/do-state',
)

/**
 * Build the async `open` used by the Workers bundle. Wraps
 * `makeJspiWebsocketOpen` with the subrequest counting hook.
 *
 * Exposed so callers who want to plug the function into their own
 * imports bundle (bypassing `enableWebsocketForJspiWorkers`) can do
 * so — mirrors the `makeJspiWebsocketOpen` escape hatch on the
 * generic JSPI transport.
 */
export function makeWorkersWebsocketOpen(
  options: WebsocketWorkersOptions = {},
): (
  url: string,
  subprotocols?: readonly string[],
  headers?: ReadonlyArray<readonly [string, Uint8Array]>,
) => Promise<JspiConnection> {
  const inner = makeJspiWebsocketOpen(options)
  const hook = options.onOutgoingSubrequest
  if (!hook) return inner

  return async (url, subprotocols, headers) => {
    // Fire the hook AFTER the JSPI open helper has validated URL
    // parsing + rejectOpen but BEFORE it constructs the WebSocket.
    // The current shape of makeJspiWebsocketOpen runs both validation
    // and construction inline, so we reproduce the validation guards
    // here to keep the hook accurate; if a future refactor pulls
    // validation out we drop the duplication.
    let parsed: URL
    try {
      parsed = new URL(url)
    } catch (e) {
      // Let the inner open produce the canonical error message.
      return inner(url, subprotocols, headers)
    }
    if (parsed.protocol !== 'ws:' && parsed.protocol !== 'wss:') {
      return inner(url, subprotocols, headers)
    }
    if (options.rejectOpen) {
      const why = options.rejectOpen(url)
      if (why !== null && why !== undefined) {
        return inner(url, subprotocols, headers)
      }
    }
    try {
      hook(url)
    } catch (e) {
      throw new Error(
        `wasmos:host/websocket: invalid-argument: subrequest hook rejected: ${
          e instanceof Error ? e.message : String(e)
        }`,
      )
    }
    return inner(url, subprotocols, headers)
  }
}
