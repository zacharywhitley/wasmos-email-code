// TypeScript declarations for embedder-callbacks-impl.mjs.
//
// Exposed via the `./embedder-callbacks` subpath in package.json so
// consumers who register JS routers for embedder-callbacks provider
// handles don't have to reach into `node_modules/.../src/embedder-callbacks-impl.mjs`
// via a relative path. The same two functions are also re-exported
// from the barrel entry (`@tegmentum/wasmos-browser`) — pick whichever
// import style suits your bundle.

/**
 * Register a JS router for a provider handle. Callback signature:
 *
 *   (funcIdx: number, args: Uint8Array) => Uint8Array
 *   // OR (JSPI mode only):
 *   (funcIdx: number, args: Uint8Array) => Promise<Uint8Array>
 *
 * Must be registered BEFORE any component whose imports declare the
 * provider gets instantiated — otherwise the reverse call surfaces
 * `no ProviderRouter registered for providerHandle=...`.
 */
export declare function registerRouter(
  providerHandle: number,
  router: (funcIdx: number, args: Uint8Array) => Uint8Array | Promise<Uint8Array>,
): void;

/**
 * Wipe every router previously bound via {@link registerRouter}. Handy
 * between tests so a leftover binding from a prior scenario doesn't
 * silently satisfy a call in the next one.
 */
export declare function clearRouters(): void;

/**
 * Encode `[u32 total_bytes | u32 count | u32 tag | u64 payload]` = 20 bytes.
 * Matches `wasmcm_runtime_guest::codec::encode_frame` for a single u64.
 * Exposed for router authors who need to emit a single-u64 result frame
 * without hand-rolling the codec.
 */
export declare function encodeSingleU64Frame(value: bigint | number): Uint8Array;
