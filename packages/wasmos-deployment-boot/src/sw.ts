/**
 * WasmOS delivery-layer Service Worker.
 *
 * Phase D3 of the delivery-layer roadmap in ADR-0017.
 *
 * Responsibilities:
 *
 * - **Cache-first** for content-addressed artifact URLs matching
 *   `${casOrigin}/<algo>/<hex>`. On hit, re-verify the cached
 *   bytes against the digest embedded in the URL before serving —
 *   a compromised cache surfaces as a network-refresh, not a
 *   silent bad-bytes response.
 * - **Network-first** for the manifest URL. The manifest is
 *   mutable (a new deployment serves a new body); cache-first
 *   would pin an old configuration.
 * - **Fall through** for every URL that matches neither pattern.
 *   The SW does not observe or cache application traffic.
 * - **Offline** for cache-first URLs: serve from cache if
 *   available; when both cache and network miss, respond 504
 *   with a diagnostic body the shim surfaces as
 *   `configuration-load-failed`.
 *
 * ## Configuration
 *
 * The SW reads its configuration from query parameters on the
 * registration URL. `registerServiceWorker()` encodes them so the
 * shim and the SW agree without a separate config channel:
 *
 * ```
 * /wasmos-sw.js?casOrigin=https://cas.wasmos.dev&manifestUrl=/manifest.json
 * ```
 *
 * ## Cache namespacing
 *
 * Uses the same `wasmos-cas-v1` cache the shim's
 * {@link CacheStorageSource} writes to, so an artifact populated
 * by one is served by the other without duplication.
 *
 * A separate `wasmos-manifest-v1` cache holds the last successful
 * manifest response for the offline fallback path.
 *
 * ## Scope
 *
 * D3 lands cache-first + network-first + verify + offline. Background
 * prefetch (design §16.3) and predictive prefetch (§16.3) are D5
 * follow-ons; they are additive event handlers on the same SW.
 *
 * ## Build note
 *
 * Distribution shape: a single ES module bundled with the shim's
 * pure functions (`parseDigest`, `verifyDigest`) inlined. Until a
 * bundler config lands (D5 CDN topology), a build step
 * concatenating this file with `digest.ts` produces the shippable
 * `wasmos-sw.js`. In-repo consumers TypeScript-check as-is.
 */

/// <reference lib="webworker" />

import { parseDigest, verifyDigest } from "./digest.js";

declare const self: ServiceWorkerGlobalScope;

const CAS_CACHE = "wasmos-cas-v1";
const MANIFEST_CACHE = "wasmos-manifest-v1";

interface SwConfig {
  /** CAS origin, e.g. `"https://cas.wasmos.dev"`. No trailing slash. */
  readonly casOrigin: string;
  /**
   * URL of the runtime manifest. Absolute or origin-relative;
   * compared as a string after URL normalization.
   */
  readonly manifestUrl: string;
  /**
   * Same-origin URL of the detached signature envelope. Passed
   * through cache-fallback the same as the manifest.
   */
  readonly signatureUrl: string;
}

function readConfig(): SwConfig | null {
  // The Service Worker registration URL carries the config in its
  // query string. `self.location` is the script URL; encoding
  // params there survives page reloads without a message channel.
  try {
    const url = new URL(self.location.href);
    const casOrigin = url.searchParams.get("casOrigin");
    const manifestUrl = url.searchParams.get("manifestUrl");
    if (!casOrigin || !manifestUrl) return null;
    const signatureUrl = url.searchParams.get("signatureUrl")
      ?? `${manifestUrl}.sig`;
    return {
      casOrigin: casOrigin.replace(/\/+$/, ""),
      manifestUrl,
      signatureUrl,
    };
  } catch {
    return null;
  }
}

const CAS_URL_PATTERN = /\/(blake3|sha256)\/([0-9a-fA-F]+)$/;

function matchCasUrl(url: string, casOrigin: string): string | null {
  if (!url.startsWith(`${casOrigin}/`)) return null;
  const match = url.slice(casOrigin.length).match(CAS_URL_PATTERN);
  if (!match) return null;
  const algo = match[1];
  const hex = match[2];
  return `${algo}:${hex}`;
}

function absoluteUrl(input: string): string {
  try {
    return new URL(input, self.location.href).toString();
  } catch {
    return input;
  }
}

self.addEventListener("install", (event) => {
  // Take over immediately on install. The shim registers the SW at
  // page load; there is no benefit to waiting for the next
  // navigation.
  event.waitUntil(self.skipWaiting());
});

self.addEventListener("activate", (event) => {
  event.waitUntil((async () => {
    // Clean up caches from prior schema versions. Only two caches
    // are load-bearing at D3; the delete pass keeps repeat-visit
    // storage from growing under quota pressure.
    const keep = new Set([CAS_CACHE, MANIFEST_CACHE]);
    const names = await caches.keys();
    await Promise.all(
      names
        .filter((name) => name.startsWith("wasmos-") && !keep.has(name))
        .map((name) => caches.delete(name)),
    );
    await self.clients.claim();
  })());
});

self.addEventListener("fetch", (event) => {
  const config = readConfig();
  if (!config) return; // No config — treat like a passthrough SW.

  const url = event.request.url;

  const casDigest = matchCasUrl(url, config.casOrigin);
  if (casDigest !== null) {
    event.respondWith(handleCasRequest(event.request, casDigest));
    return;
  }

  const manifestAbs = absoluteUrl(config.manifestUrl);
  const signatureAbs = absoluteUrl(config.signatureUrl);
  if (url === manifestAbs || url === signatureAbs) {
    event.respondWith(handleManifestRequest(event.request));
    return;
  }

  // Everything else: passthrough. No default cache; not our lane.
});

async function handleCasRequest(request: Request, digestWire: string): Promise<Response> {
  const cache = await caches.open(CAS_CACHE);
  const cached = await cache.match(request);
  if (cached) {
    // Re-verify. A compromised cache surfaces here rather than in
    // the consumer.
    try {
      const bytes = new Uint8Array(await cached.clone().arrayBuffer());
      const digest = parseDigest(digestWire);
      await verifyDigest(digest, bytes);
      return cached;
    } catch {
      // Fall through to a network refresh; delete the tampered entry.
      await cache.delete(request);
    }
  }

  let networkResponse: Response;
  try {
    networkResponse = await fetch(request);
  } catch {
    return diagnosticResponse(
      504,
      `wasmos-sw: cache miss and network unavailable for ${digestWire}`,
    );
  }
  if (!networkResponse.ok) {
    return networkResponse;
  }

  // Re-verify the network response before caching. A hash-mismatch
  // response is refused; the shim's own CacheStorageSource layer
  // will also verify, but doing it here means we never populate the
  // cache with bad bytes.
  const responseClone = networkResponse.clone();
  try {
    const bytes = new Uint8Array(await networkResponse.clone().arrayBuffer());
    const digest = parseDigest(digestWire);
    await verifyDigest(digest, bytes);
  } catch (err) {
    return diagnosticResponse(
      502,
      `wasmos-sw: network response failed digest verification for ${digestWire}: ${(err as Error).message}`,
    );
  }

  try {
    await cache.put(request, responseClone);
  } catch {
    // Cache write failures are non-fatal; the fresh response is
    // still returned. Storage-quota-exceeded lands here most often.
  }
  return networkResponse;
}

async function handleManifestRequest(request: Request): Promise<Response> {
  const cache = await caches.open(MANIFEST_CACHE);
  try {
    const fresh = await fetch(request);
    if (fresh.ok) {
      try {
        await cache.put(request, fresh.clone());
      } catch {
        // Non-fatal — same story as CAS cache puts.
      }
      return fresh;
    }
    // Non-2xx: prefer the cached copy if we have one, else return
    // the network response verbatim so callers see the status.
    const cachedFallback = await cache.match(request);
    return cachedFallback ?? fresh;
  } catch {
    // Network failed entirely — offline. Serve cached if any; else
    // 504 so the shim surfaces `configuration-load-failed`.
    const cachedFallback = await cache.match(request);
    return cachedFallback ?? diagnosticResponse(
      504,
      "wasmos-sw: manifest revalidation offline and no cached copy",
    );
  }
}

function diagnosticResponse(status: number, message: string): Response {
  return new Response(message, {
    status,
    statusText: "wasmos-sw diagnostic",
    headers: { "Content-Type": "text/plain; charset=utf-8" },
  });
}
