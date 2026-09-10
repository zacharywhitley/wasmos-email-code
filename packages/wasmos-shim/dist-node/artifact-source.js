/**
 * Host-side of the `wasmos:bootstrap-host/artifact-source` import.
 *
 * The shim's fetch strategy:
 *
 * 1. Check the Cache API (populated by prior visits and, in D3, by
 *    the Service Worker).
 * 2. On cache miss, fetch from the artifact's URL, verify the hash,
 *    populate the cache, return.
 * 3. On any digest mismatch (cached or fetched), evict and refuse.
 *    Two consecutive mismatches abort with `configuration-invalid`
 *    per design §14.
 *
 * The URL for a digest is `${casOrigin}/${algo}/${hex}` per design
 * §8.2. Callers supply `casOrigin` at construction; hosting the CAS
 * on the same origin as the application avoids CORS entirely.
 */
import { ShimError } from "./errors.js";
import { parseDigest, verifyDigest } from "./digest.js";
const CACHE_NAME = "wasmos-cas-v1";
export class CacheStorageSource {
    #casOrigin;
    #maxBytes;
    #fetch;
    #cache;
    constructor(opts) {
        this.#casOrigin = opts.casOrigin.replace(/\/+$/, "");
        this.#maxBytes = opts.maxBytes;
        this.#fetch = opts.fetch ?? globalThis.fetch.bind(globalThis);
        this.#cache = opts.cache;
    }
    async fetch(digestWire) {
        const digest = parseDigest(digestWire);
        const url = this.#urlFor(digest);
        const cache = await this.#getCache();
        if (cache) {
            const cached = await cache.match(url);
            if (cached) {
                const bytes = new Uint8Array(await cached.arrayBuffer());
                try {
                    await verifyDigest(digest, bytes);
                    this.#enforceSizeCap(digest, bytes.byteLength);
                    return bytes;
                }
                catch (err) {
                    // Cached bytes no longer match. Evict and refetch once.
                    await cache.delete(url);
                    if (!(err instanceof ShimError))
                        throw err;
                    // fall through to network
                }
            }
        }
        const response = await this.#fetchFromNetwork(url, digest);
        const bytes = new Uint8Array(await response.arrayBuffer());
        await verifyDigest(digest, bytes);
        this.#enforceSizeCap(digest, bytes.byteLength);
        if (cache) {
            // Store a fresh Response so subsequent reads get a clean body.
            await cache.put(url, new Response(bytes, {
                headers: {
                    "Content-Type": "application/wasm",
                    "Cache-Control": "public, max-age=31536000, immutable",
                },
            }));
        }
        return bytes;
    }
    #urlFor(digest) {
        return `${this.#casOrigin}/${digest.algo}/${digest.wire.slice(digest.algo.length + 1)}`;
    }
    async #getCache() {
        if (this.#cache !== undefined)
            return this.#cache;
        const caches = globalThis.caches;
        if (!caches) {
            this.#cache = null;
            return null;
        }
        try {
            this.#cache = await caches.open(CACHE_NAME);
        }
        catch {
            this.#cache = null;
        }
        return this.#cache;
    }
    async #fetchFromNetwork(url, digest) {
        let response;
        try {
            response = await this.#fetch(url, {
                credentials: "omit",
                redirect: "error",
            });
        }
        catch (err) {
            throw new ShimError("configuration-load-failed", `network fetch for ${digest.wire} failed: ${err.message}`);
        }
        if (!response.ok) {
            const tag = response.status === 404
                ? "configuration-provider-not-found"
                : "configuration-load-failed";
            throw new ShimError(tag, `HTTP ${response.status} fetching ${digest.wire} from ${url}`);
        }
        return response;
    }
    #enforceSizeCap(digest, actualBytes) {
        if (this.#maxBytes !== undefined && actualBytes > this.#maxBytes) {
            throw new ShimError("configuration-invalid", `artifact ${digest.wire} is ${actualBytes} bytes; cap is ${this.#maxBytes}`);
        }
    }
}
//# sourceMappingURL=artifact-source.js.map