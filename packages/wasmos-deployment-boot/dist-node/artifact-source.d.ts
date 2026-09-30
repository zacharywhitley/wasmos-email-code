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
export interface ArtifactSource {
    /** Resolve `digest` to bytes. Verifies hash before returning. */
    fetch(digestWire: string): Promise<Uint8Array>;
}
export interface CacheStorageSourceOptions {
    /** CAS origin, e.g. `"https://cas.wasmos.dev"`. No trailing slash. */
    casOrigin: string;
    /** Optional size cap per artifact in bytes. */
    maxBytes?: number;
    /**
     * Fetch implementation override. Defaults to `globalThis.fetch`.
     * Injectable for tests.
     */
    fetch?: typeof fetch;
    /**
     * Cache Storage instance. Defaults to `caches.open(CACHE_NAME)`.
     * Injectable for tests; may be `null` to disable caching entirely
     * (e.g. workerd or a private-mode browser without cache access).
     */
    cache?: Cache | null;
}
export declare class CacheStorageSource implements ArtifactSource {
    #private;
    constructor(opts: CacheStorageSourceOptions);
    fetch(digestWire: string): Promise<Uint8Array>;
}
