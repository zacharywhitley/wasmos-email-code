# WasmOS Delivery and Distribution Architecture

- **Status:** Proposed
- **Date:** 2026-08-02
- **Audience:** WasmOS Runtime Team
- **Depends on:**
  [ADR-0002 FC admission integration](../adr/0002-fc-admission-integration.md),
  [ADR-0004 portable adapter owns capability semantics](../adr/0004-portable-adapter-owns-capability-semantics.md),
  [ADR-0006 wasmos-init bootstrap](../adr/0006-wasmos-init-bootstrap.md),
  [ADR-0009 zerofs-wasm backing](../adr/0009-zerofs-wasm-as-fs-backing.md)
- **Related contracts:**
  `wit/deps/wasmos-bootstrap/bootstrap.wit`,
  `wit/deps/wasmos-manifest/types.wit`,
  `wit/deps/host-artifact-fetch/fetch.wit`,
  `wit/deps/wasmos-bootstrap-host/host.wit`

## 1. Executive Summary

This document specifies how WasmOS artifacts are delivered to a host —
in the browser, in a JS runtime (workerd, Deno, Node), and in
provisioning environments (Wasmtime, native).

The delivery layer sits **under** the accepted bootstrap architecture,
not beside it. `wasmos-init` (ADR-0006) remains the single boot entry
point. The manifest format is `wasmos:manifest@0.1.0` (existing WIT).
Artifact retrieval is the existing `host:artifact-fetch@0.1.0` contract.
This document adds the missing piece: how bytes reach the host that
implements those contracts, cached correctly, verified correctly,
streaming where possible, and identical across adopt and provision
modes at the artifact layer.

Design principles:

1. **The delivery layer targets existing WIT contracts.** No parallel
   manifest format. No parallel fetch API. Where the existing contracts
   are inadequate, extend them via WIT change — do not fork.
2. **Adopt and provision modes are architecturally distinct.**
   Delivery flows for each are described separately.
3. **The Component Model is a resolved capability, not a delivery
   primitive.** Delivery cannot assume CM is available; it must bring
   up whatever runtime `wasmos-init` needs to itself select a CM
   provider (ADR-0006 §8, Phase 8).
4. **Integrity is not trust.** Content addressing verifies bytes match a
   digest. Trust — who signed the manifest, whether admission allows
   the workload — is a separate layer, wired through the existing
   admission gate (ADR-0002) and trust providers (ADR-0006 §17-18).

## 2. Relationship to Existing Architecture

This document does not introduce a new subsystem. It specifies the
delivery side of subsystems that already exist.

| Design concept                         | Existing home                                                              | Reuse mode                                                                                                                                        |
|----------------------------------------|----------------------------------------------------------------------------|---------------------------------------------------------------------------------------------------------------------------------------------------|
| Bootstrap entry point                  | `wit/deps/wasmos-bootstrap/bootstrap.wit`, `crates/wasmos-init/`           | Unchanged. Delivery invokes `bootstrap.init()` after wasmos-init bytes reach the host.                                                            |
| Deployment description                 | `wit/deps/wasmos-manifest/types.wit` — `deployment-manifest`               | Delivery consumes this shape. Any external serialization (JSON, CBOR) is a codec over these types.                                                |
| Content-addressed byte retrieval       | `wit/deps/host-artifact-fetch/fetch.wit` — `fetch(digest) -> list<u8>`     | Delivery implements this host-side. Browser: cache + fetch(). Native: cache + OCI/HTTPS.                                                          |
| Bootstrap host imports                 | `wit/deps/wasmos-bootstrap-host/host.wit` — `artifact-source`, `environment`, `diagnostics` | Delivery satisfies `artifact-source` in adopt mode (JS shim + Service Worker) and in provision mode (native cache + registry client).             |
| Machine probing (feature detection)    | `crates/wasmos-machine/`, FeatureCreature                                  | Runs after wasmos-init loads. Delivery does not pre-probe; it just gets wasmos-init to the host.                                                  |
| Resolver / provider selection          | `crates/resolver/`, `crates/wasmos-capability/`                            | Runs after wasmos-init loads. Delivery has no role in provider selection.                                                                         |
| Component Model provider selection     | ADR-0006 Phase 8, `crates/wasmos-cm-selector/`, `crates/adapter-wasm-cm/`  | Runs after wasmos-init loads. Delivery may cache the WasmCM runtime-guest artifact but does not select between native CM and WasmCM.              |
| Admission                              | ADR-0002, `wit/deps/wasmos-admission/`, `crates/controller-allow-all/`     | Delivery does not bypass admission. Every workload artifact passes through the controller declared in the manifest after retrieval.               |
| Trust / signing                        | ADR-0006 §17-18 (Citadel, Fortunecookie)                                   | Manifest signatures verify against a trust root supplied to wasmos-init. Delivery transports the signature envelope; it does not evaluate it.     |
| Adopt vs provision mode                | ADR-0006 §4, `crates/wasmos-runtime-provider/`                             | Delivery has separate flows per mode. `RuntimeProvider` (Phase 11) is the seam for provision-mode engine selection.                               |

Nothing on this list is rewritten by this design.

## 3. Design Goals

- Minimize first-run latency on the browser.
- Minimize repeat-visit downloads via immutable caching.
- Overlap network transfer with compilation via streaming
  instantiation.
- Support offline operation for previously-cached artifact sets.
- Support incremental updates at component granularity.
- Deliver identical artifact bytes across adopt and provision modes.
- Never bypass admission, capability enforcement, or trust checks.
- Fail loudly and diagnosably on cache miss, network failure, digest
  mismatch, signature mismatch, or admission denial.

## 4. Non-Goals

- Browser-wide shared caches (ruled out by storage partitioning).
- A new manifest schema.
- A new content-addressed URL scheme distinct from what
  `host:artifact-fetch` already accepts.
- Automatic version selection when an application does not pin
  runtime versions.
- Bidirectional patch synthesis (delta updates land as a later phase
  with an explicit contract, §16).

## 5. Constraints

### 5.1 Adopt vs Provision Modes (ADR-0006 §4)

**Adopt mode.** The host already owns the WebAssembly engine (browser
V8, workerd V8, Deno, Node, JS-embedded runtimes). WasmOS lands on top
of an engine it did not choose. The delivery layer's job is to move
artifact bytes into that engine's `WebAssembly.compile` /
`instantiateStreaming` surface.

**Provision mode.** WasmOS chooses and starts the engine (Wasmtime
today; WAMR through `crates/host-wamr`, WasmEdge, or others in
future). The delivery layer's job is to move artifact bytes to a
place the engine can read (filesystem, in-process buffer, OCI layer).

The two modes share the artifact byte format, digest scheme, manifest
shape, and admission model. They do not share the transport or the
cache substrate.

### 5.2 Browser Platform Constraints

Modern browsers partition storage by top-level site. Consequences:

- Cache is scoped per browser profile per origin per runtime version.
- Service Worker registration and caches are origin-scoped.
- `SharedArrayBuffer` and threads require COOP + COEP headers
  (`Cross-Origin-Opener-Policy: same-origin`,
  `Cross-Origin-Embedder-Policy: require-corp`). Artifacts fetched
  cross-origin must be served with `Cross-Origin-Resource-Policy:
  cross-origin` (or `same-site`) and `crossorigin=anonymous` on the
  fetch.
- `WebAssembly.instantiateStreaming` requires
  `Content-Type: application/wasm` on the response. A CDN that
  serves `application/octet-stream` disables streaming.
- Content Security Policy requires `script-src 'wasm-unsafe-eval'`
  (or the newer `wasm-src` directive when available) to permit Wasm
  instantiation from fetched bytes.
- Cross-origin Wasm fetches must send `Access-Control-Allow-Origin`
  from the CDN or the fetch fails; `Cache-Control` headers apply
  independently of CORS and are honored per origin.
- Storage quotas are per-origin and can be evicted under pressure
  without notice. Delivery must handle eviction between page loads.

The delivery layer does not assume any of these are configured; it
detects and reports failure diagnostically (§14).

### 5.3 Cache Sharing (or the Lack Thereof)

Under storage partitioning, cache hits accrue mainly to *repeat visits
to the same origin*. Fanning a WasmOS deployment across many origins
gives up cache sharing. This is a physical constraint of the platform;
it is stated here so the roadmap does not implicitly promise savings
that only appear on repeat visits.

## 6. Two Delivery Flows

### 6.1 Adopt Mode

```
Host page load
    ↓
JS shim (small: <20 KB compressed)
    ↓
Feature detection (WebAssembly, SW, SAB, streaming compile)
    ↓
Fetch runtime manifest (bytes + optional signature envelope)
    ↓
Fetch wasmos-init core module (streaming compile, cached)
    ↓
Instantiate wasmos-init with host-supplied bootstrap-host imports
    ↓
wasmos-init.init(config_ptr, config_len)
    ↓                       ← from here on, ADR-0006 governs
    ↓  Phases 1-9 (probe, plan, validate, foundation, instantiate,
    ↓  handoff, running) run inside wasmos-init
    ↓
wasmos:bootstrap/bootstrap.init() returns system handle
    ↓
Application starts against wasmos:runtime
```

The JS shim's total responsibility:

1. Feature-detect the host.
2. Fetch the manifest and (if present) its signature envelope.
3. Fetch wasmos-init and Wasm-instantiate it.
4. Register a Service Worker if the host supports it, for
   subsequent cache-first fetches.
5. Provide the `wasmos:bootstrap-host` imports wasmos-init needs
   during boot — `artifact-source`, `environment`, `diagnostics`.
6. Surface init errors diagnostically.

The shim contains **no operating-system logic**. It contains no
resolver, no capability model, no CM selection, no admission logic,
no scheduler. Those live inside wasmos-init and the components it
composes.

Realistic size expectation for the shim: **10-30 KB compressed**. The
original 5-20 KB figure was optimistic; the shim must bundle enough
JavaScript to detect features and speak the `bootstrap-host` import
surface. This does not include wasmos-init itself, which is a
separately-cached artifact.

### 6.2 Provision Mode

```
Host binary starts (Wasmtime embedder, native CLI, OCI container)
    ↓
RuntimeProvider (crates/wasmos-runtime-provider) selects engine
    ↓
Local artifact cache lookup (filesystem, OCI layer, embedded)
    ↓
Load wasmos-init bytes into engine
    ↓
Instantiate wasmos-init with host-supplied bootstrap-host imports
    ↓
wasmos-init.init(config_ptr, config_len)
    ↓                       ← same as adopt mode from here
```

The provision-mode delivery layer is the OCI/filesystem/embedded
cache and (optionally) an OCI registry client. It satisfies the same
`host:artifact-fetch` and `bootstrap-host/artifact-source` contracts
the adopt-mode delivery layer satisfies.

## 7. Delivery-Layer Components

### 7.1 The JS Shim (Adopt Mode)

Runtime target: any V8-hosted environment (browser, workerd, Deno,
Node). Distribution: single file, no dependencies, `application/
javascript`. Cached indefinitely via content-addressed filename
(`wasmos-shim-<digest>.js`).

The shim is the **only artifact whose URL an application hard-codes**.
Every other artifact is referenced by digest through the manifest.

### 7.2 wasmos-init Positioning

wasmos-init is a **core WebAssembly module** whose ABI is documented
in `crates/wasmos-init/src/lib.rs` and formalized (post-Phase-10) as
`wasmos:bootstrap@1.0.0`. The delivery layer treats it as an artifact
like any other: named by digest, cached, streaming-compiled when
possible.

wasmos-init MUST NOT depend on the Component Model (ADR-0006 §34
invariant 1). The delivery layer inherits that constraint: nothing in
the boot chain up to and including wasmos-init instantiation requires
CM. The `bootstrap-host` imports the shim provides are core-Wasm
functions.

**Published artifact pair.** The repo's `just wasmos-init` recipe
(wrapping `scripts/build-wasmos-init.sh`) produces:

- `dist/wasmos-init.wasm` — the core module built from
  `crates/wasmos-init/` for `wasm32-unknown-unknown --release` with
  default features. Opt-in `cm-selector` / `handoff` builds are
  separate artifacts and are out of scope for the delivery baseline.
- `dist/wasmos-init.config.json` — sidecar naming the artifact's
  blake3 digest (in the `blake3:<hex>` form §8.1 specifies), size in
  bytes, source commit, and build timestamp. Shape:

  ```json
  {
    "artifact": "wasmos-init.wasm",
    "digest": "blake3:<hex>",
    "size_bytes": <int>,
    "built_from_commit": "<git sha>",
    "built_at": "<rfc3339>"
  }
  ```

The pair mirrors the `{adapter-wasm-cm.component.wasm,
adapter-wasm-cm.slots.json}` pair already published under the same
directory. A deployer plugs the digest into their
`wasmos:manifest@0.1.0` (§7.3) as the wasmos-init dependency
`component-ref { digest, name, satisfies }`; the D1-instantiate shim
resolves that digest through `host:artifact-fetch@0.1.0` (§7.4) to
load the bytes back. Because the manifest names every artifact by
digest, changing wasmos-init changes exactly one line of the
manifest, and no delivery-layer code needs a new version constant.

The D4 per-machine snapshot cache (§12.3) reserves extension key
`wizer:wasmos-init:v1` — exported as
`wasmos_snapshot_cache::WIZER_WASMOS_INIT_EXTENSION_KEY` — for the
Wizered post-init linear-memory bytes attached to a boot snapshot.

### 7.3 Manifest: `wasmos:manifest@0.1.0`

The manifest is the existing `deployment-manifest` record
(`wit/deps/wasmos-manifest/types.wit:153-201`). It already carries
what a delivery layer needs:

- `control-plane`, `controller`, `target` — the three required
  `component-ref { digest, name, satisfies }` entries.
- `components: list<component-ref>` — additional referenceable
  artifacts.
- `composition: list<composition-step>` — declarative composition
  plan.
- `workloads: list<workload-ref>` — additional content-addressed
  workloads.
- `caps-granted`, `preopens`, `required-features` — policy inputs
  the resolver and admission gate consume.
- `manifest-digest: option<string>` — self-digest for sealed
  manifests.

A JSON serialization of this record is the on-disk / on-network form.
CBOR, TOML, or registry-fetched forms are equally valid codecs. The
delivery layer's contract is with the record types, not any specific
codec.

The manifest is **not** a runtime version selector. The runtime
version is whichever wasmos-init digest the manifest transitively
depends on (via the control-plane component's own dependency graph).
This eliminates the "who picks 0.5.0" ambiguity — the manifest pins
digests all the way down.

### 7.4 Artifact Fetch: `host:artifact-fetch@0.1.0`

`fetch(digest) -> list<u8>` is the guest-facing contract. Guests that
need bytes named only by digest (composers, admission controllers
resolving workload envelopes, verify pipelines resolving ancestor
cookies) import this interface. See
`wit/deps/host-artifact-fetch/fetch.wit:43-69`.

Host contracts (unchanged from the WIT):

- MUST verify returned bytes hash to `digest` before returning.
- MAY consult multiple sources in any order.
- SHOULD apply a bounded size limit.
- MUST NOT block indefinitely.

The delivery layer implements this host-side. In adopt mode the
implementation is JS: check Cache Storage → check IndexedDB blob
store → fetch() from CDN → verify hash → populate cache → return
bytes. In provision mode the implementation is Rust: check
filesystem cache → check OCI registry client → verify hash →
populate cache → return bytes.

The fallback chain in provision mode is expressed as a
`Composed` source over an ordered pair of layers: writable caches
registered with `.with_cache()` (consulted first), and read-only
fallback sources registered with `.with_source()` (consulted after
every cache reports `NotFound`). On a fallback-source hit,
`Composed` **populates every cache that missed** with the returned
bytes — a cold `FsCache` becomes warm on first run instead of
waiting for external tooling to seed it. `NotFound` from any
member is fall-through; any other error (notably
`InvalidArgument` on a digest mismatch) is fatal for the whole
chain so a compromised cache is never silently bypassed. Cache-
write failures during populate are logged and swallowed: a full
disk degrades to network-only rather than aborting the boot.

**Vendored artefact optimisation.** Two of the artefacts
`host:artifact-fetch` resolves are built in sibling repositories and
checked in under `dist/` verbatim:
`adapter-wasm-cm.component.wasm` (from the `wasm-cm` repo, via `just
dist-adapter-wasm-cm`) and `zerofs-wasm.component.wasm` (from
`Barre/zerofs-wasm`). Before publish they are shrunk in-place by
`just optimize-vendored-wasm` (`scripts/optimize-vendored-wasm.sh` +
`scripts/splice-optimized-wasm-modules.py`). Binaryen 131's `wasm-opt`
refuses Component Model input directly
(github.com/WebAssembly/binaryen/issues/6728), so the recipe unbundles
each top-level core module via `wasm-tools component unbundle`,
optimises the extracted core module with `wasm-opt -Oz --strip-debug
--strip-producers`, and splices the optimized bytes back into the
component's textual form before re-encoding with `wasm-tools parse`.
Round-tripping preserves the WIT contract byte-for-byte, and
`dist/adapter-wasm-cm.slots.json` is regenerated from the optimized
component (funcIdx values follow the WIT declaration order the binary
embeds, so the sidecar is stable across re-encoding — the recipe
regenerates it so any future drift is loud instead of silent). Landed
shrinks: `adapter-wasm-cm` 135.9 KiB → 98.1 KiB (-28%); `zerofs-wasm`
6.1 MiB → 3.7 MiB (-39%). Both drops reduce the bytes browsers stream
through `WebAssembly.instantiateStreaming` and the bytes the CAS host
serves per §8.

### 7.5 Service Worker as an `artifact-source` Implementation

The Service Worker, when available, satisfies the JS shim's
`artifact-source` calls without a network round trip on repeat visits.
Responsibilities:

- Cache-first for content-addressed URLs (safe because digests are
  immutable).
- Network-first for the manifest URL (mutable — a new deployment
  requires a fresh manifest).
- Background revalidation of the manifest during idle time.
- Integrity verification: reject cached bytes whose SRI hash no
  longer matches the requested digest (guards against a compromised
  cache).
- Diagnostic reporting when a required digest is not in cache and
  the network is unavailable — see §14.

Service Worker constraints the design accepts explicitly:

- Storage is per-origin and evictable. The SW never assumes prior
  cache state.
- The SW execution context is event-driven with no DOM. All
  operations are `fetch`/`caches`/`indexedDB`.
- SW registration requires HTTPS (or `localhost`).
- SW updates are cache-controlled independently of the shim; a
  new SW version does not automatically invalidate the shim URL.

If the host does not support Service Workers (workerd, Deno, Node),
the shim falls back to Cache API only (workerd) or in-process
memoization + host filesystem (Deno, Node).

## 8. Content-Addressed Storage

### 8.1 Digest Scheme

Digests are strings of the form `<algo>:<hex>`. The two algorithms
in use in the tree are:

- `blake3:<hex>` — default (`wit/deps/wasmos-manifest/types.wit:29`,
  `wit/deps/host-artifact-fetch/fetch.wit:47`).
- `sha256:<hex>` — accepted where blake3 is unavailable.

The delivery layer normalizes to `blake3:` when possible. A host that
supports only one algorithm returns `invalid-argument` for input
under a different scheme, per `fetch.wit:31-33`.

### 8.2 URL Shape

Content-addressed artifact URLs follow the pattern:

```
https://<cas-origin>/<algo>/<hex>
```

Examples:

```
https://cas.wasmos.dev/blake3/9ac41f...
https://cas.wasmos.dev/sha256/91ab52...
```

The URL is a delivery detail. Guests never see it — they see only
digests through `host:artifact-fetch`. The origin is configurable per
deployment; a self-hosted CAS at the deploying application's origin
is a supported topology and avoids cross-origin complications.

### 8.3 HTTP Semantics

Artifacts:

```
Cache-Control: public, max-age=31536000, immutable
Content-Type: application/wasm
Access-Control-Allow-Origin: *   (or a specific origin)
Cross-Origin-Resource-Policy: cross-origin
```

Manifests:

```
Cache-Control: no-cache, must-revalidate
Content-Type: application/json
```

The manifest revalidates on every load; the artifacts never do
(content-addressed, safely immutable).

## 9. Streaming Compilation

```
fetch(url, { integrity: `sha256-${base64hash}` })
    ↓
WebAssembly.compileStreaming(response)
    ↓
WebAssembly.instantiate(module, imports)
```

Requirements the delivery layer enforces or reports:

- `application/wasm` MIME type on the response (checked; failure is
  reported diagnostically with the actual MIME received).
- CORS headers if the CDN is on a different origin from the app
  (checked; failure surfaces as `runtime-unavailable` via the
  bootstrap error variant).
- CSP `'wasm-unsafe-eval'` in `script-src` or an explicit
  `wasm-src` allowance (not checkable from JS; failure surfaces as
  a browser error at instantiation).
- COOP + COEP headers on the top-level document if any component
  in the graph requires `SharedArrayBuffer` (checked via
  `crossOriginIsolated`; failure surfaces as a graph-resolution
  error when the manifest declares a `wasi-threads` capability
  requirement).

The SRI (`integrity` attribute on fetch) provides an in-browser
second-line hash check. Servers must send permissive CORS for SRI
verification to run on cross-origin responses.

Brotli compression on the CDN side is recommended (Wasm compresses
well). Compressed transfer is transparent to streaming compilation.

## 10. Manifest Trust

### 10.1 The Trust Root

The manifest is the trusted root of the delivery graph. If an
attacker can substitute the manifest, they can name any bytes as any
component. Immutable content-addressed artifact URLs do not protect
against this — the attacker publishes malicious components at valid
digests and lists those digests in a malicious manifest.

Therefore the manifest MUST be signed when trust matters.

### 10.2 Signature Envelope

The manifest is served as a JSON document alongside an optional
detached signature envelope:

```
GET /wasmos.manifest.json      → the manifest JSON
GET /wasmos.manifest.json.sig  → detached signature (JWS or COSE_Sign1)
```

The signature is verified against a trust root supplied to wasmos-
init via the `wasmos:bootstrap-host/environment` import. Trust roots
come from:

- **Adopt mode:** the JS shim carries the trust root inline (public
  key or key set). Rotation requires a shim update.
- **Provision mode:** the trust root comes from Citadel-managed
  local storage (ADR-0006 §17), from an OS keychain, from a TPM, or
  from PKCS#11.

An unsigned manifest is accepted only when the deployment policy
declares it acceptable. The default is `signature-required`; strict-
policy deployments (`policy-denied` init error, per
`bootstrap.wit:96`) reject unsigned manifests.

### 10.3 Admission Integration

Manifest signature verification is a *distribution-layer* check. It
answers "did the deployment operator sign this manifest?" It does
NOT answer "should this workload be allowed to run?" That question
is answered by the manifest's declared `controller` (admission
gate, ADR-0002).

The admission gate runs **after** the artifact bytes reach the host
and **before** the target is instantiated (`wasmos:manifest/types.
wit:143-151`). The delivery layer does not bypass it. Delivering a
malicious component to a strict-policy host results in an admission
denial, not silent execution.

### 10.4 Attestation of the Loader

The JS shim itself is loaded from a URL. An attacker who compromises
the shim's origin serves a malicious shim that ignores signatures
entirely. Mitigations:

- Load the shim via SRI: `<script src="wasmos-shim-<digest>.js"
  integrity="sha256-...">`.
- Host the shim on the same origin as the manifest (so a partial
  compromise of a third-party CDN does not compromise the loader).
- In high-trust deployments, the shim is inlined in the top-level
  HTML — no separate fetch.

None of this is a substitute for HTTPS + a real trust store; it
narrows the attack surface but does not eliminate it. The
"Bootstrap Trust Caveat" in ADR-0006 §29 applies here unchanged: a
compromised host runs whatever the host wants to run.

## 11. Component Model Bootstrap Ordering

CM is not a delivery primitive. It is a capability whose provider is
selected by the resolver (ADR-0006 Phase 8).

The delivery order for a manifest that declares CM requirements is:

1. Delivery layer fetches wasmos-init and instantiates it. (Core
   Wasm; no CM required.)
2. wasmos-init runs Phases 1-4 (feature detection, machine graph,
   bootstrap log, capability model). Still no CM.
3. wasmos-init runs Phase 8 (CM provider selection). The resolver
   picks between the native CM (Wasmtime, browser JS host with
   component-model shim) and WasmCM (`crates/adapter-wasm-cm/`,
   `dist/adapter-wasm-cm.component.wasm`).
4. If WasmCM is selected, the delivery layer fetches
   `adapter-wasm-cm.component.wasm` by digest (already vendored;
   also available via CAS). The WasmCM runtime-guest is a normal
   content-addressed artifact.
5. Once a CM provider is bound, the resolver proceeds through the
   remaining manifest graph.

The delivery layer does not know or care which CM provider is
selected. It just fetches whichever digest the resolver asks for.

## 12. Wizer Scope

Wizer freezes linear memory after an initialization phase, producing
a Wasm module whose data segments encode the post-init heap. It
reduces *runtime initialization work*, not compile time. Restore is
not a separate step — the snapshot IS the instantiation input.

### 12.1 What Can Be Snapshotted

A service is snapshottable when its post-init state is **invariant
across the machines it will run on**. Concretely:

- Fixed lookup tables, parsed constants, deserialized static
  configuration.
- Interned string pools, precomputed regex NFAs, sorted vocabularies.
- Immutable data structures whose contents do not depend on the
  target machine.

### 12.2 What Cannot Be Snapshotted (and why the original design's list
is wrong)

The resolver's outputs are machine-dependent by construction (ADR-
0006 §11). The following are NOT safely snapshottable at the
service level:

- **Capability registry.** Its contents depend on which providers
  the resolver picked on this machine. Snapshotting fixes the
  provider set, defeating per-machine resolution.
- **Scheduler.** Configuration (queue counts, worker counts) is
  policy-driven and may vary per deployment.
- **Audit log.** Signing keys and stream bindings resolve per
  machine.

What *can* be snapshotted at the service level:

- **Scheduler state machine skeleton** — the code paths and
  constant tables, not the registered actors.
- **Audit-log schema and codecs** — the message shapes, not the
  signing material.
- **Logging codec tables** — the format strings and severity
  tables, not the sinks.

The Wizer wins here are real but modest: 10-30% off cold-start init
for the affected services, not the "kernel is instant" implication
of the original design.

### 12.3 Per-Machine Snapshot Caching (Larger Win)

A larger win comes from snapshotting the *resolved graph* per
machine, once, on first boot, and reusing that snapshot on
subsequent boots on the same machine. This is not Wizer; it is a
persistent cache of the resolver's output plus the Wasm modules
composed with their imports bound.

- **Adopt mode:** stored in IndexedDB per origin per manifest
  digest, invalidated when the manifest digest changes.
- **Provision mode:** stored on the filesystem next to the
  artifact cache, invalidated the same way.

This gives a "warm boot" path that skips the resolver on cache hit.
Introspection (ADR-0006 §14 explainability) is preserved by storing
the resolution explanation alongside the snapshot.

### 12.4 Which Services to Wizer First

Ordered by expected impact per unit of engineering effort:

1. **wasmos-init** itself — its Phase 1-4 initialization is fully
   deterministic and produces a static state machine.
2. **DuckLink / SQLink** — parsed schema tables, prepared statement
   caches.
3. **Logging** — format tables.

Everything else waits for the per-machine snapshot cache (§12.3)
which subsumes most of the win.

#### 12.4.1 wasmos-init Binary Size Floor

`dist/wasmos-init.wasm` after `just wasmos-init` (default features,
`[profile.wasm-release]`, `wasm-opt -Oz`, all wasm-opt strip flags on):

| Rev / attempt                                    | Size       | Δ         |
| ------------------------------------------------ | ---------- | --------- |
| baseline (wasm-release + wasm-opt)               | 20 737 B   | —         |
| + `--remap-path-prefix` for sysroot + repo root  | 20 453 B   |   −284 B  |
| + `init_msg!` (drop `alloc::format!` on wasm32)  | 19 749 B   |   −988 B  |
| + cfg-gate `{feature} supported` in wasmos-machine | 14 015 B |  −6 722 B |

The dominant win was the third row: the
`alloc::format!("{feature} supported")` call inside
`wasmos_machine::build_machine_graph` was pulling
`<WasmFeature as Display>::fmt` → `<Formatter>::pad_integral` →
`core::str::count::do_count_chars` → `<u32 as Display>::fmt` into the
linked module through the format-args vtable. That whole chain (~4 KiB
of code plus data) is dead on arrival on wasm32 because the log
`init()` writes to is discarded at return — the caller only reads the
numeric status code. The `[cfg(not(target_arch = "wasm32"))]` guard in
`crates/wasmos-machine/src/lib.rs::build_machine_graph` keeps the rich
per-feature line on host targets (where `wasmos-machine`'s tests grep
for `"simd supported"`), and emits a static `"feature supported"`
marker on wasm32.

The `init_msg!` macro in `crates/wasmos-init/src/lib.rs` applies the
same pattern to `InitError::explanation` — every `alloc::format!` in
the wasm32 codepath becomes a `&'static str` fallback because the
wasm32 `init` export builds an `InitError`, calls `e.status_code()`,
and throws the struct away without ever reading `explanation`.

Attempted and NOT landed (documented so future readers do not repeat
the experiment):

- **Skip `desired_system` `Requirement::push` on wasm32.** Preserves
  capability-ID validation but drops the actual push. Measured saving:
  126 B. Not worth the `#[cfg(target_arch = "wasm32")]` split — the
  `BTreeMap::drop` machinery it targets stays alive as long as
  `InitConfig::desired_system: Vec<Requirement>` exists in the type
  graph.
- **Skip `desired_system` parsing entirely on wasm32.** Measured
  saving: 1 309 B. Would silently accept malformed capability IDs on
  wasm32 (host build fails them with `InitErrorCause::ConfigDecode`).
  A quiet fail-open on the wasm32 side is not worth the byte budget.
- **Alternate global allocator (`dlmalloc-rs`, `lol_alloc`).** The
  current `wasm32_env::BumpAlloc` in `crates/wasmos-init/src/lib.rs`
  is ~140 B of code total. Every candidate replacement adds more.
- **Nightly `-Zbuild-std=core,alloc -Zbuild-std-features=panic_immediate_abort`.**
  Would rebuild the standard library without location metadata /
  panic-message strings. Skipped because the workspace commits to
  stable Rust; if a future ADR moves to nightly this is a large
  additional win (~1 KiB of remaining `/rustc/…` paths in the data
  section plus panic-fmt code).

Structural floor at 14 015 B — the things you cannot easily shrink
without changing types or the crate's public API:

- **`decode_config` + `read_utf8`** (~2.5 KiB together) — the TLV
  parser and its `core::str::from_utf8` call. `read_utf8` is
  load-bearing on all builds (arbitrary host-supplied bytes reach it).
- **`BTreeMap<String, String>::drop` + `BTreeMap<CapabilityId,
  Vec<Provider>>::drop`** (~2.4 KiB together) — emitted defensively
  because `Requirement::policy` and `ProviderRegistry`'s inner map are
  in the type graph. Removing them requires changing
  `wasmos-capability`'s public types.
- **`run_bootstrap` + `build_machine_graph`** (~1 KiB together) — the
  state-machine itself plus the machine-snapshot build.
- **`wasm32_env::BumpAlloc` + Rust allocator shims** (~200 B).
- **Data section** (~2.3 KiB) — mostly panic-message strings and
  Rust source-path panic locations, plus the 200-byte
  `Display for u{32,64}` digit-pair table pulled through the
  format-args vtable in the element section.
#### 12.4.2 Wizer Measurement: `wasmos-init` (2026-08-03)

The first empirical Wizer pass on `wasmos-init.wasm` produced a size
regression rather than a savings, because `run_bootstrap` dropped all
its state at return — the frozen memory was unreachable ballast, and
a runtime `init()` re-did 100% of the work. A refactor landed on
2026-08-03 flips both signs.

##### Measurements

Baselines evolved as `wasmos-machine` and `wasmos-init` shed
formatter machinery (§12.4.1). The final Wizer numbers are taken
after those cleanups.

| variant                                              | size (bytes) | delta          |
|------------------------------------------------------|--------------|----------------|
| `dist/wasmos-init.wasm` (pre-refactor baseline)      | 14 015       | —              |
| `dist/wasmos-init-wizered.wasm` (pre-refactor)       | 16 532       | +2 517 (+18%)  |
| `dist/wasmos-init.wasm` (post-refactor baseline)     | 14 283       | +268 vs pre    |
| `dist/wasmos-init-wizered.wasm` (post-refactor)      | 15 590       | +1 307 (+9.1%) |

The refactor:

- Adds a wasm32-only `POST_BOOT: PostBootCell` — a `'static` cell
  storing `(canned_config_bytes, resulting_status)` in an inline
  fixed-size buffer (no heap references). See
  `crates/wasmos-init/src/lib.rs` `mod post_boot`.
- `wizer_initialize` now populates `POST_BOOT` with the canned
  12-byte "magic + version + zero fields" frame and its resulting
  status, then calls `wasm32_env::reset_bump_heap()` — the bump
  allocator's `OFFSET` is rewound and the region it handed out is
  zeroed. wasm-opt's post-Wizer pass collapses the resulting
  all-zero data segments.
- `init(config_ptr, config_len)` first calls `POST_BOOT.lookup(bytes)`.
  On a byte-for-byte match it returns the cached status directly, no
  state machine, no allocations. On a miss it runs bootstrap and
  repopulates `POST_BOOT` so subsequent identical calls hit even
  without Wizer.
- A gated debug export `__wasmos_init_post_boot_hits() -> u32`
  reports the number of cache hits since instantiation. On a Wizered
  module a single `init(canned_ptr, 12)` call bumps this to `1`
  before touching the driver.

Verified runtime behavior of the Wizered artifact
(`scratchpad/wizer-verify/`, wasmtime 26 host):

```
hits before any init call: 0
first init(canned)  status=0 hits_after=1   # Wizer-frozen hit
second init(canned) status=0 hits_after=2   # same
init(empty)         status=1 hits_after=2   # miss (different config)
second init(empty)  status=1 hits_after=3   # hit (repopulated on miss)
```

The size math: the post-refactor baseline grows 268 bytes (POST_BOOT
static footprint + `reset_bump_heap` + the `__wasmos_init_post_boot_hits`
export in wizered builds, plus the extraction of the shared
`run_init_uncached` helper). The Wizered delta drops from +2 517 to
+1 307 — down from +18% to +9.1% — because the snapshot no longer
ships the bootstrap's transient allocations as data segments; the
zero-filled heap collapses out.

The residual +9.1% is Wizer's data-segment fragmentation overhead
plus the extra `wizer_initialize` and `__wasmos_init_post_boot_hits`
exports (each carries a small function-index / export-name cost).
It is unlikely to shrink further without changing what
`wizer_initialize` writes.

##### Options considered but not taken

- **Option (b) — cache authoritatively across configs.** §12.2 warns
  that resolver output depends on the target machine; caching a
  boot outcome across different runtime configs risks silently
  returning a status derived from build-time canned inputs. Rejected
  in favor of option (a): byte-for-byte config equality on the cache
  key.
- **Storing the full `BootResult` in `POST_BOOT`.** The wasm32
  `init` export only returns a `u32` status, so callers never
  observe the structured `BootResult`. Storing only
  `(config_bytes, status)` keeps `POST_BOOT`'s footprint below one
  cache line and lets `reset_bump_heap` safely zero the region the
  bootstrap driver used. Storing `BootResult` would require keeping
  the bump-heap allocations live and would balloon the snapshot.

##### Retained tooling

- `wizer` Cargo feature (opt-in — default builds remain identical to
  pre-refactor)
- `just wasmos-init-wizered` / `scripts/build-wasmos-init-wizered.sh`
- Snapshot-cache reservation
  `WIZER_WASMOS_INIT_EXTENSION_KEY = "wizer:wasmos-init:v1"`

`dist/wasmos-init.wasm` remains the shipped artifact.
`dist/wasmos-init-wizered.wasm` is a diagnostic sibling, regenerable
on demand; per-machine snapshot caching (§12.3) still subsumes the
majority of the boot-time win once landed.

## 13. Component Distribution Granularity

Every major WasmOS subsystem is a separately fetchable component,
named by digest in the manifest:

- Core: wasmos-init, WasmCM runtime-guest, capability registry,
  lifecycle manager.
- Infrastructure: logging, audit, scheduler, control plane.
- Storage: ZeroFS (`dist/zerofs-wasm.component.wasm`), RustFS,
  S3-WASM.
- Networking: Zenoh, WireGuard, Cloudflare transport.
- Distributed runtime: Continuity, Girder, Raft, CRDT.
- Database: DuckLink, SQLink.
- AI: TVM runtime, cognition.

The application's manifest declares which of these are required.
The resolver enforces the dependency closure. The delivery layer
fetches only what the closure names.

Capability bundles (§16) are logical groupings — a manifest that
declares "database-runtime" expands to a fixed set of digests. The
expansion happens at manifest build time, not at delivery time.

## 14. Cache Miss, Offline, and Failure Modes

The delivery layer must handle:

- **Cold cache online:** fetch every needed artifact. Slow first run.
- **Warm cache online:** cache-first; manifest revalidates.
- **Warm cache offline:** cache-first; if a required digest is
  missing, boot fails with `configuration-load-failed` (ADR-0006
  §26).
- **Manifest changed while offline:** stale manifest boots the last
  known good configuration; a diagnostic warns that the manifest
  could not revalidate.
- **Digest mismatch:** cached bytes fail SRI check. Delivery evicts
  and refetches. Two consecutive mismatches abort with
  `configuration-invalid`.
- **Cache eviction between page loads:** delivery detects missing
  artifacts and refetches transparently online; fails as above
  offline.

Every failure carries a structured error per
`wit/deps/wasmos-bootstrap/bootstrap.wit:71-100`. No silent
degradation.

## 15. Native Deployment

The provision-mode delivery layer supports three transport
substrates. The manifest and digest scheme are identical across all
three.

### 15.1 Filesystem

Content-addressed layout:

```
/var/lib/wasmos/cas/
    blake3/9ac41f.../<bytes>
    sha256/91ab52.../<bytes>
manifests/
    current.json       → sealed manifest
    current.json.sig   → detached signature
```

### 15.2 OCI Image

Each artifact is a separate OCI layer with a media type of
`application/vnd.wasm.component.v1+wasm` (or the core-module
equivalent). The manifest is a config blob. Delivery uses the
existing OCI distribution client.

### 15.3 Embedded

For firmware-style deployments, the manifest and artifacts are
compiled into the host binary. Delivery is memcpy. `crates/wasmos-
init/` already supports this via its `no_std` build.

### 15.4 What This Does Not Share With Browser Delivery

- No Service Worker.
- No Cache Storage.
- No CORS, CSP, or COOP/COEP concerns.
- No storage partitioning.
- Different `RuntimeProvider` (Wasmtime, WAMR) than the JS host.

The *artifact bytes* and the *manifest shape* are identical. The
transport, cache substrate, and engine are not. This design does
not claim otherwise.

## 16. Future Work

### 16.1 Delta Updates

Content-addressed artifacts do not "naturally" enable delta
updates — a delta requires (source-digest, target-digest) pairs and
knowledge of client cache state. When landed, deltas will:

- Register at a well-known URL: `/deltas/<from-digest>/<to-digest>`.
- Be optional; missing deltas fall back to full artifact fetch.
- Verify to the target digest before install (belt and suspenders).

Effectiveness on Wasm is modest (binaries are structured and
Brotli-compressed). Delta updates ship as a phase only when
measurement shows a specific artifact family benefits.

### 16.2 Capability Bundles

Named groupings — `minimal-runtime`, `distributed-runtime`,
`database-runtime`, `ai-runtime` — expand at manifest build time to
a fixed digest closure. This is a build-time convenience, not a
runtime feature. Bundles ship when the ecosystem stabilizes enough
to name meaningful groupings.

### 16.3 Background Prefetch

The Service Worker prefetches likely-needed artifacts during idle
time based on manifest revalidation. Bounded by origin storage
quota. Prefetch respects `Save-Data` and Data-Saver headers.

### 16.4 Shared WasmOS Origin (with Security Analysis)

A future WasmOS PWA hosting multiple applications under a common
origin would give a shared artifact cache. Security analysis
required before this ships:

- Under a shared origin, one component's storage access reaches
  every other component's stored data. Storage isolation between
  hosted applications would need to be enforced at the WasmOS
  layer, not the browser layer.
- Every application under the shared origin would share the same
  SW and cache — a bug in one becomes a vulnerability for all.
- Trust roots and admission policies would need to be per-hosted-
  application, not per-origin.

This is a large feature with a substantial threat model. It is
listed here to prevent it being introduced silently; it is not
scheduled.

## 17. Implementation Roadmap

Phased against ADR-0006's existing 11-phase sequence, with delivery-
layer phases named D1-D5.

- **D1 — Content-addressed transport.** JS shim implementing
  `artifact-source` via fetch + Cache API. Provision-mode filesystem
  cache in a new `crates/wasmos-artifact-cache/` crate (I/O-bearing
  runtime service, not part of the `no_std` pre-boot provider crate).
  Blocks on ADR-0006 Phase 1.
- **D2 — Manifest codec.** JSON codec over `wasmos:manifest`
  types. Signature envelope format (JWS chosen; COSE_Sign1
  reserved). Trust-root plumbing to wasmos-init environment
  import.
- **D3 — Service Worker.** Cache-first for content-addressed URLs,
  network-first for the manifest, integrity verification, offline
  boot support. Depends on D1.
- **D4 — Wizer integration.** wasmos-init snapshot first;
  DuckLink/SQLink and logging follow. Per-machine snapshot cache
  (§12.3) depends on ADR-0006 Phases 5-6 (resolver + graph
  representation).
- **D5 — CDN topology.** Public CAS origin, hosting recipes,
  self-hosted CAS documentation, capability bundles.

## 18. Expected Outcomes

- First-run browser latency: dominated by manifest resolution +
  streaming compile of the artifact closure. No serialized full
  initialization.
- Repeat-visit latency: dominated by manifest revalidation.
  Artifacts served from Cache Storage without network.
- Update latency: only changed digests re-fetch. Rest of the graph
  reuses cache.
- Provision-mode boot latency: dominated by engine startup + Wizer-
  restored wasmos-init init.
- Trust posture: signed manifest verified against trust root;
  admission gate enforced on every workload; no downgrade path.
- Explainability preserved: the resolver's explanation is captured
  at resolution time and stored alongside the per-machine snapshot
  (ADR-0006 §14).

The delivery layer preserves WasmOS's core promise — one operating
system abstraction across every backend — by targeting the WIT
contracts that abstraction is expressed in, rather than by
introducing a parallel model beside them.
