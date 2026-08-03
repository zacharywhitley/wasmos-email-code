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
import { type Digest, parseDigest, verifyDigest } from "./digest.js";

const CACHE_NAME = "wasmos-cas-v1";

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

export class CacheStorageSource implements ArtifactSource {
  readonly #casOrigin: string;
  readonly #maxBytes: number | undefined;
  readonly #fetch: typeof fetch;
  #cache: Cache | null | undefined;

  constructor(opts: CacheStorageSourceOptions) {
    this.#casOrigin = opts.casOrigin.replace(/\/+$/, "");
    this.#maxBytes = opts.maxBytes;
    this.#fetch = opts.fetch ?? globalThis.fetch.bind(globalThis);
    this.#cache = opts.cache;
  }

  async fetch(digestWire: string): Promise<Uint8Array> {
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
        } catch (err) {
          // Cached bytes no longer match. Evict and refetch once.
          await cache.delete(url);
          if (!(err instanceof ShimError)) throw err;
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

  #urlFor(digest: Digest): string {
    return `${this.#casOrigin}/${digest.algo}/${
      digest.wire.slice(digest.algo.length + 1)
    }`;
  }

  async #getCache(): Promise<Cache | null> {
    if (this.#cache !== undefined) return this.#cache;
    const caches = (globalThis as unknown as { caches?: CacheStorage }).caches;
    if (!caches) {
      this.#cache = null;
      return null;
    }
    try {
      this.#cache = await caches.open(CACHE_NAME);
    } catch {
      this.#cache = null;
    }
    return this.#cache;
  }

  async #fetchFromNetwork(url: string, digest: Digest): Promise<Response> {
    let response: Response;
    try {
      response = await this.#fetch(url, {
        credentials: "omit",
        redirect: "error",
      });
    } catch (err) {
      throw new ShimError(
        "configuration-load-failed",
        `network fetch for ${digest.wire} failed: ${(err as Error).message}`,
      );
    }
    if (!response.ok) {
      const tag = response.status === 404
        ? "configuration-provider-not-found"
        : "configuration-load-failed";
      throw new ShimError(
        tag,
        `HTTP ${response.status} fetching ${digest.wire} from ${url}`,
      );
    }
    return response;
  }

  #enforceSizeCap(digest: Digest, actualBytes: number): void {
    if (this.#maxBytes !== undefined && actualBytes > this.#maxBytes) {
      throw new ShimError(
        "configuration-invalid",
        `artifact ${digest.wire} is ${actualBytes} bytes; cap is ${this.#maxBytes}`,
      );
    }
  }
}
