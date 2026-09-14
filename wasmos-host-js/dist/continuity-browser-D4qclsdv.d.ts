import { K as KvProtocol, W as WorkloadId, G as Generation, F as FenceGuard, S as SubstrateProtocol, C as ContinuityKvProtocol } from './continuity-protocol-Bp5l414y.js';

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

/**
 * Convenience one-shot: construct a fresh in-memory KV backend and
 * return both the `KvProtocol` handle (so callers can drive it from
 * JS — inject failures, take snapshots) and the import bundle to
 * plug into the outer imports object under the `wasmos:host/kv` key.
 */
declare function makeInMemoryKvForBrowser(): {
    readonly protocol: KvProtocol;
    readonly imports: Record<string, unknown>;
};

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

/**
 * Convenience one-shot: construct a fresh `FenceGuard` +
 * `SubstrateProtocol` + `ContinuityKvProtocol` set for a browser
 * host, and return every handle plus the two import bundles.
 * Callers who need finer control (e.g. shared fence guard across
 * multiple substrate registrations) should reach for the classes
 * directly.
 */
declare function makeContinuityBundleForBrowser(options: {
    readonly workloadId: WorkloadId;
    readonly generation: Generation;
    readonly kv: KvProtocol;
}): {
    readonly fence: FenceGuard;
    readonly substrate: SubstrateProtocol;
    readonly kvProtocol: ContinuityKvProtocol;
    readonly substrateImports: Record<string, unknown>;
    readonly kvImports: Record<string, unknown>;
};

export { makeInMemoryKvForBrowser as a, makeContinuityBundleForBrowser as m };
