# WasmOS Delivery — Hosting Recipes

- **Status:** Reference material
- **Date:** 2026-08-03
- **Companion to:** [ADR-0017](../adr/0017-wasmos-delivery.md),
  [docs/design/wasmos-delivery.md](wasmos-delivery.md)

This document is operator-facing recipes for standing up the CAS
origin and the manifest URL that the WasmOS shim consumes. It
does not introduce new design; every requirement here is a
consequence of the delivery-layer design decisions accepted in
ADR-0017.

## 1. What has to be served

Two resource classes, with materially different HTTP semantics:

### 1.1 Content-addressed artifacts

URL: `${cas-origin}/<algo>/<hex>` (design §8.2).

- `<algo>` is `blake3` or `sha256`.
- `<hex>` is 64 characters (both digests are 32 bytes).
- The URL is immutable: the same URL always returns the same
  bytes.

Headers the origin MUST return:

```
Content-Type: application/wasm
Cache-Control: public, max-age=31536000, immutable
Access-Control-Allow-Origin: *
Cross-Origin-Resource-Policy: cross-origin
```

Rationale:

- `application/wasm` is required for
  `WebAssembly.instantiateStreaming`; a mismatch disables
  streaming compile silently.
- `immutable` opts out of every conditional-revalidation heuristic
  browsers apply. Combined with `max-age=31536000`, the browser
  keeps the artifact until eviction.
- `Access-Control-Allow-Origin: *` — permissive by choice; the
  bytes are content-addressed and safe to share. Tighten to a
  specific origin if only one app is expected to read.
- `Cross-Origin-Resource-Policy: cross-origin` is required for
  the artifact to be usable under `COEP: require-corp` on the
  consuming document. Without it, threads and SharedArrayBuffer
  break for downstream Wasm.

Optional but recommended:

```
Content-Encoding: br
Vary: Accept-Encoding
```

Brotli helps first-visit latency; streaming compile works
transparently over compressed transfer. Wasm compresses well,
though gains vary by content.

Two of the artefacts an origin serves — `adapter-wasm-cm.component.wasm`
and `zerofs-wasm.component.wasm` — are Component Model binaries
vendored from sibling repositories. Before publishing them, run `just
optimize-vendored-wasm`: it shrinks each with `wasm-opt -Oz` through the
unbundle / splice / re-encode pipeline described in
[wasmos-delivery.md §7.4](wasmos-delivery.md), because Binaryen 131
refuses component input directly. The recipe overwrites `dist/*.
component.wasm` only when the shrink clears 5% and the result passes
`wasm-tools validate`; otherwise it leaves the original in place. Doing
this before publish shrinks the CDN byte budget and the browser's
streaming-compile time in equal measure.

### 1.2 The manifest and its signature envelope

URLs (defaults; either may be overridden via `BootOptions`):

- Manifest: `${app-origin}/wasmos.manifest.json`
- Signature: `${app-origin}/wasmos.manifest.json.sig`

Headers the origin MUST return:

```
Content-Type: application/json
Cache-Control: no-cache, must-revalidate
Access-Control-Allow-Origin: <the app origin>
```

Rationale:

- The manifest is mutable — a new deployment serves a new body.
  Cache-first would pin an old configuration. The shim fetches
  with `cache: "no-cache"` and the Service Worker (§D3) treats
  the URL as network-first. Cache-Control on the origin
  reinforces both.
- Signature envelope headers are identical (also mutable —
  signature changes with the manifest).

## 2. Topologies

### 2.1 Same-origin (recommended for simplicity)

Serve the app HTML, the shim JS, the manifest, the signature,
and the CAS from the same origin. No CORS, no partitioning
questions.

```
https://app.example.com/
    index.html
    wasmos-shim-<digest>.js
    wasmos.manifest.json
    wasmos.manifest.json.sig
    cas/
        blake3/<hex>
        sha256/<hex>
```

Trade-offs:

- Simplest to reason about.
- Cache is per-origin — repeat visits to this exact origin
  benefit; visits to any other origin do not share.
- CORS is unnecessary; the manifest may omit
  `Access-Control-Allow-Origin` if nothing else consumes it
  cross-origin.

### 2.2 Split CAS on a CDN

Serve the app from `app.example.com`; serve CAS from
`cas.example.com` (or a shared `cas.wasmos.dev` for
multi-project deployments).

```
https://app.example.com/wasmos.manifest.json      (mutable, per-app)
https://cas.example.com/blake3/<hex>              (immutable, shared)
```

Trade-offs:

- Multiple apps under the same organization can share CAS bytes
  by reference, though not by browser cache (storage partitioning
  is per top-level site).
- CORS + CORP headers are required (see §1.1).
- The shim's SW registers under `app.example.com` and cannot
  intercept `cas.example.com` fetches. The SW's cache-first CAS
  behavior turns into pure network-first for cross-origin CAS
  URLs unless the CDN itself caches at the edge.

### 2.3 OCI registry as backing store

For provision-mode deployments and for adopt-mode deployments
where the operator wants image-registry semantics, back the CAS
with an OCI registry (Docker Hub, GHCR, GitLab Container
Registry, Zot). One layer per artifact; the CAS URL scheme is a
translation of the OCI manifest.

The `wasmos-artifact-cache::FsCache` and the future OCI source
speak the same [`ArtifactSource`] trait; a provisioning script
can pull from OCI once and populate the filesystem CAS the
runtime reads from.

[`ArtifactSource`]: ../../crates/wasmos-artifact-cache/src/source.rs

## 3. HTTP header cheat sheet

Full set an origin should return, split by URL class.

### 3.1 CAS artifacts (`/*/[0-9a-f]+`)

```
HTTP/1.1 200 OK
Content-Type: application/wasm
Cache-Control: public, max-age=31536000, immutable
Access-Control-Allow-Origin: *
Cross-Origin-Resource-Policy: cross-origin
Content-Encoding: br            (recommended)
Vary: Accept-Encoding
```

### 3.2 Manifest (`/wasmos.manifest.json`)

```
HTTP/1.1 200 OK
Content-Type: application/json
Cache-Control: no-cache, must-revalidate
Access-Control-Allow-Origin: <app origin>
```

### 3.3 Signature envelope (`/wasmos.manifest.json.sig`)

Identical to the manifest.

### 3.4 The shim script

Same origin as the app. Load via `<script>` with an SRI hash so
a compromised static host cannot substitute a malicious shim
without detection:

```html
<script
  src="/wasmos-shim-<digest>.js"
  integrity="sha256-<base64hash>"
  crossorigin="anonymous"
></script>
```

```
HTTP/1.1 200 OK
Content-Type: application/javascript
Cache-Control: public, max-age=31536000, immutable
```

## 4. Cross-origin isolation (COOP / COEP)

Required by the top-level document only when any component in
the graph needs `SharedArrayBuffer` (Rust `wasi-threads`,
multi-threaded WebAssembly, Girder actor scheduler on shared
memory). The manifest's `required-features` declares this; the
shim detects `crossOriginIsolated === true` and reports a
graph-resolution error when the feature is declared but the
document was not isolated.

Top-level document headers:

```
Cross-Origin-Opener-Policy: same-origin
Cross-Origin-Embedder-Policy: require-corp
```

CAS artifacts (see §3.1) already return `CORP: cross-origin`
which satisfies the embedder policy.

Documents that do not need SharedArrayBuffer should NOT set
COEP — it breaks embedded content (iframes, images from other
origins without CORP headers).

## 5. Cache-warming and rollout

- **New deployments.** The new manifest points at new digests
  for any changed components; unchanged components keep their
  digests. Cache-warming happens organically on the first visit
  after the manifest URL revalidates.
- **CDN pre-warming.** For latency-sensitive deployments,
  pre-fetch every digest from the CDN edge before flipping the
  manifest. This turns the first user's visit from cold-CDN into
  warm-CDN.
- **Rollback.** Serve the previous manifest. Because artifacts
  are content-addressed, both manifest versions coexist safely in
  the CAS. No cache invalidation, no rebuild.
- **Trust-root rotation.** Serve the new signature envelope
  signed under the new key. Clients whose trust root does not yet
  include the new `kid` reject the manifest with `policy-denied`
  and boot fails — plan the rotation window accordingly. The
  shim's snapshot cache (§D4) does not auto-invalidate on trust-
  root change; callers rotating trust roots must call
  `SnapshotStore.delete()` for prior manifest keys or bump a
  cache-namespace prefix.

## 6. Reference host configurations

The following are illustrative snippets — adapt to the operator's
existing infrastructure. None of them are prescribed.

### 6.1 nginx (same-origin)

```nginx
server {
    listen 443 ssl http2;
    server_name app.example.com;

    root /srv/wasmos-app;

    # CAS: immutable
    location ~ ^/cas/(blake3|sha256)/[0-9a-f]{64}$ {
        add_header Content-Type application/wasm always;
        add_header Cache-Control "public, max-age=31536000, immutable" always;
        add_header Cross-Origin-Resource-Policy cross-origin always;
        add_header Access-Control-Allow-Origin "*" always;
    }

    # Manifest: revalidate every load
    location = /wasmos.manifest.json {
        add_header Cache-Control "no-cache, must-revalidate" always;
    }
    location = /wasmos.manifest.json.sig {
        add_header Cache-Control "no-cache, must-revalidate" always;
    }

    # Everything else: default
    location / {
        try_files $uri $uri/ /index.html;
    }
}
```

### 6.2 Cloudflare Workers / R2 (split CAS on a CDN)

Fetch from R2 with the CAS layout, returning the correct headers.
Not code in this document — a Workers implementation that fronts
R2 with the required headers is straightforward and lives with
the operator.

### 6.3 Static host (Vercel, Netlify, GitHub Pages)

Most static hosts allow per-path header configuration
(`_headers`, `vercel.json`, `netlify.toml`). Set the header sets
from §3 on the corresponding paths. If the host cannot set
`Cross-Origin-Resource-Policy`, WasmOS boots but the artifact
cannot participate in a COEP-isolated document.

## 7. What NOT to do

- Do NOT serve CAS bytes with a mutable `Cache-Control`. The URL
  is immutable; a mutable cache directive wastes reads.
- Do NOT serve the manifest with `immutable`. New deployments
  will not be observed.
- Do NOT put a `?v=...` query on any URL. The shim assumes URLs
  without query strings; query strings will not participate in
  the SW's URL matching.
- Do NOT put the shim on a third-party CDN without SRI. A CDN
  compromise substitutes a shim that ignores signatures.
- Do NOT set COEP on a document that does not need
  SharedArrayBuffer. It breaks unrelated embeds and is not a
  security win by default.
- Do NOT serve the manifest signed under an old trust-root key
  after rotating clients to a new key. Boot will fail with
  `policy-denied`.
