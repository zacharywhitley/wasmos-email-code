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
import { ShimError } from "./errors.js";
/**
 * Register the delivery SW. Returns the registration on success,
 * `null` when the environment does not support Service Workers,
 * throws {@link ShimError} on registration failure.
 */
export async function registerServiceWorker(opts) {
    const nav = globalThis.navigator;
    if (!nav?.serviceWorker)
        return null;
    const url = new URL(opts.scriptUrl, self.location.href);
    url.searchParams.set("casOrigin", opts.casOrigin.replace(/\/+$/, ""));
    url.searchParams.set("manifestUrl", opts.manifestUrl);
    url.searchParams.set("signatureUrl", opts.signatureUrl ?? `${opts.manifestUrl}.sig`);
    try {
        const registerOptions = { type: "module" };
        if (opts.scope !== undefined)
            registerOptions.scope = opts.scope;
        return await nav.serviceWorker.register(url.toString(), registerOptions);
    }
    catch (err) {
        throw new ShimError("internal-error", `service worker registration failed: ${err.message}`);
    }
}
/**
 * Unregister every WasmOS delivery SW under the current origin.
 * Intended for tests, feature toggles, and rescue paths — not
 * called by `boot()`.
 */
export async function unregisterServiceWorkers() {
    const nav = globalThis.navigator;
    if (!nav?.serviceWorker)
        return 0;
    const registrations = await nav.serviceWorker.getRegistrations();
    let count = 0;
    for (const reg of registrations) {
        const scriptUrl = reg.active?.scriptURL ?? reg.installing?.scriptURL
            ?? reg.waiting?.scriptURL ?? "";
        if (/wasmos.*sw/.test(scriptUrl)) {
            if (await reg.unregister())
                count += 1;
        }
    }
    return count;
}
//# sourceMappingURL=register-sw.js.map