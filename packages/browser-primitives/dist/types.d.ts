/**
 * Shared types for `@wasmos/browser-primitives`.
 *
 * Each `wasmos:browser-*` interface produces a registration tuple
 * matching the shape wasmcm-runtime-guest hosts (and cognition's
 * `WasmosBrowserInvoker.buildImportRouters`) consume.
 */
/** Router closure wasmcm-runtime-guest calls into. */
export type WasmcmRouter = (funcIdx: number, argsFrame: Uint8Array) => Uint8Array | Promise<Uint8Array>;
/** One interface registration — one entry per imported interface. */
export interface WasmcmRegistration {
    readonly interfaceName: string;
    readonly numFuncs: number;
    readonly makeRouter: () => WasmcmRouter;
}
//# sourceMappingURL=types.d.ts.map