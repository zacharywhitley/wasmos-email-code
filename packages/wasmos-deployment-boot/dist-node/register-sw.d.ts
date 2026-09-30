/**
 * Register the WasmOS delivery Service Worker.
 *
 * The SW's config (CAS origin, manifest URL, signature URL) is
 * encoded as query parameters on the script URL — the SW reads
 * them from `self.location.search` on install and again on every
 * `fetch` event. Encoding via the URL means the shim and the SW
 * agree without a `postMessage` handshake and the config survives
 * page reloads.
 *
 * Registration is best-effort. Environments without Service
 * Worker support (workerd, Deno, Node) return null; the shim
 * continues booting through {@link CacheStorageSource} directly.
 * A registration failure is not fatal — the shim reports it
 * diagnostically and boots without the SW.
 */
export interface RegisterServiceWorkerOptions {
    /**
     * Script URL of the compiled Service Worker. Must be same-
     * origin as the page. The delivery config is appended to this
     * URL as query parameters.
     */
    scriptUrl: string;
    /** CAS origin, e.g. `"https://cas.wasmos.dev"`. No trailing slash. */
    casOrigin: string;
    /** URL of the runtime manifest. */
    manifestUrl: string;
    /**
     * URL of the detached signature envelope. Defaults to
     * `${manifestUrl}.sig`.
     */
    signatureUrl?: string;
    /**
     * Scope the SW controls. Defaults to the directory containing
     * `scriptUrl`, matching browser default.
     */
    scope?: string;
}
/**
 * Register the delivery SW. Returns the registration on success,
 * `null` when the environment does not support Service Workers,
 * throws {@link ShimError} on registration failure.
 */
export declare function registerServiceWorker(opts: RegisterServiceWorkerOptions): Promise<ServiceWorkerRegistration | null>;
/**
 * Unregister every WasmOS delivery SW under the current origin.
 * Intended for tests, feature toggles, and rescue paths — not
 * called by `boot()`.
 */
export declare function unregisterServiceWorkers(): Promise<number>;
