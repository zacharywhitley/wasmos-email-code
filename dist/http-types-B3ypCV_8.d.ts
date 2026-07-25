/**
 * Shared types for `wasmos:host/http` bindings.
 *
 * Broken out so the runtime-agnostic protocol module (`http-protocol.ts`)
 * doesn't have to pull in `host-js.ts` — which imports Node-guarded
 * transport glue and would create an unwanted dependency cycle.
 */
/**
 * The shape jco emits on the JS side for the WIT `request` record in
 * `wasmos:host/http`. All fields are required — jco fills defaults on
 * the wasm side before the call arrives here.
 */
interface WasmosHostHttpRequest {
    readonly method: string;
    readonly url: string;
    readonly headers: ReadonlyArray<readonly [string, Uint8Array]>;
    readonly body: Uint8Array;
    readonly timeoutNs: bigint;
}
/**
 * The shape jco expects back for `response`. `status` is `u16` on the
 * WIT side; keep it as a JS number in [0, 65535].
 */
interface WasmosHostHttpResponse {
    readonly status: number;
    readonly headers: ReadonlyArray<readonly [string, Uint8Array]>;
    readonly body: Uint8Array;
}

export type { WasmosHostHttpRequest as W, WasmosHostHttpResponse as a };
