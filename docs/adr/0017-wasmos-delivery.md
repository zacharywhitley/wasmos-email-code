# ADR-0017 — WasmOS Delivery and Distribution Architecture

- **Status:** Accepted (D1-D5 landed; see §Phased-implementation)
- **Date:** 2026-08-02 (proposed) / 2026-08-03 (accepted)
- **Supersedes:** —
- **Superseded by:** —
- **Depends on:** [ADR-0002 FC admission integration](0002-fc-admission-integration.md),
  [ADR-0004 portable adapter owns capability semantics](0004-portable-adapter-owns-capability-semantics.md),
  [ADR-0006 wasmos-init bootstrap](0006-wasmos-init-bootstrap.md),
  [ADR-0009 zerofs-wasm backing](0009-zerofs-wasm-as-fs-backing.md)
- **Related docs (this repo):**
  `docs/design/wasmos-delivery.md` (the full design this ADR accepts),
  `wit/deps/wasmos-bootstrap/bootstrap.wit`,
  `wit/deps/wasmos-manifest/types.wit`,
  `wit/deps/host-artifact-fetch/fetch.wit`,
  `wit/deps/wasmos-bootstrap-host/host.wit`,
  `crates/wasmos-init/`, `crates/wasmos-runtime-provider/`
- **Related repos:**
  `tegmentum/wasmos-host-js` (JS host implementation the browser shim
  will invoke), `tegmentum/wit-js-bindgen` (browser scaffold that
  currently hard-codes loader responsibilities the shim will absorb)
- **Related memory:** —

## Context

The delivery side of WasmOS — how artifact bytes reach a host that
implements `wasmos:bootstrap` — has never been named as its own
subsystem. It emerged in three places:

1. A JS-side loader lineage (`@tegmentum/wasmbrowsers`,
   `@tegmentum/wasmworkers`, since deprecated) that collapsed into
   the `wit-js-bindgen` browser scaffold plus per-deploy examples in
   `wasm-continuity/examples/`. The scaffold does feature detection,
   fetches components, and instantiates them, but the responsibilities
   are not separated from a specific deploy shape.
2. A native-side pattern where `crates/wasmos-runtime-provider/`
   (ADR-0009 Phase 11) selects an engine and hands it artifacts, but
   the "where the artifacts came from" step is left implicit.
3. A content-addressed byte-retrieval interface —
   `host:artifact-fetch@0.1.0` (`wit/deps/host-artifact-fetch/
   fetch.wit`) — that guests import when they need bytes named only
   by digest, with the host contract "resolve the digest against
   local cache, OCI registry, HTTPS URL, or a composition of all
   three." No host implementation of this interface has been
   canonicalized. The wasmos:manifest record type
   (`wit/deps/wasmos-manifest/types.wit`) is fully content-addressed
   but has no formal binding to a delivery transport.

The gap has produced two categories of drift:

- **Boot-flow ambiguity.** ADR-0006 makes wasmos-init the single boot
  entry, but the "before wasmos-init" step — how its bytes reach the
  host, how the manifest is fetched, how signatures are checked — is
  reinvented per deployment target. Every new host lane (browser,
  workerd, Deno, Wasmtime CLI, OCI container) has reimplemented some
  variation of this without a shared contract.
- **Silent capability bypass.** Ad-hoc loaders fetch component bytes
  over HTTPS with only integrity hashes and hand them to the engine.
  The admission gate (ADR-0002) and trust roots (ADR-0006 §17-18) sit
  on paths some loaders skip. This has not yet caused an incident,
  but the shape guarantees it eventually will.

`docs/design/wasmos-delivery.md` (dated 2026-08-02) specifies the
delivery layer as a subsystem that targets the existing WIT contracts
above. This ADR names the decision and scopes the phased rollout.

## Decision

**Adopt the WasmOS Delivery and Distribution Architecture as specified
in `docs/design/wasmos-delivery.md`.** Implementation proceeds in five
phases (D1-D5) sequenced against ADR-0006's Phases 1-11.

Core invariants adopted from the design (§1, §10):

1. The delivery layer targets existing WIT contracts. No parallel
   manifest format. No parallel fetch API. Where existing contracts
   are inadequate, extend them via WIT change — do not fork.
2. Adopt and provision modes are architecturally distinct at the
   delivery layer. Shared artifact bytes, manifest shape, digest
   scheme, and admission model. Separate transport, cache substrate,
   engine.
3. The Component Model is a resolved capability, not a delivery
   primitive. Delivery must bring up wasmos-init on core Wasm alone;
   wasmos-init selects CM per ADR-0006 Phase 8.
4. Integrity is not trust. Content addressing verifies bytes match a
   digest. Manifest signing answers "did the operator sign this
   deployment"; admission answers "should this workload run." Both
   are separate from delivery and must not be bypassed.

### Existing tree → design mapping

The design's subsystems map onto substantial infrastructure that
already exists. This ADR names the mappings so implementation reuses
rather than replaces.

| Design concept                     | Existing home                                                                | Reuse mode                                                                                                                                    |
|------------------------------------|------------------------------------------------------------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------|
| Bootstrap entry                    | `wit/deps/wasmos-bootstrap/bootstrap.wit`, `crates/wasmos-init/`             | Unchanged. Delivery invokes `bootstrap.init()` after wasmos-init bytes reach the host.                                                        |
| Deployment description             | `wit/deps/wasmos-manifest/types.wit` — `deployment-manifest`                 | Delivery consumes this record. JSON/CBOR/registry-fetched forms are codecs over the record; no new schema.                                    |
| Content-addressed byte retrieval   | `wit/deps/host-artifact-fetch/fetch.wit` — `fetch(digest) -> list<u8>`       | Delivery implements this host-side, both in the JS shim (D1 adopt) and in a new `crates/wasmos-artifact-cache/` crate (D1 provision).         |
| Bootstrap host imports             | `wit/deps/wasmos-bootstrap-host/host.wit` — `artifact-source`, `environment`, `diagnostics` | Delivery satisfies `artifact-source` in both modes. `environment` carries the trust root supplied to wasmos-init.                             |
| RuntimeProvider                    | `crates/wasmos-runtime-provider/` (ADR-0009 Phase 11)                        | Extended with a filesystem/OCI/embedded artifact-cache implementation on the provision side.                                                  |
| JS host                            | `@tegmentum/wasmos-host-js`, `@tegmentum/wit-js-bindgen` browser scaffold    | The JS shim (D1 adopt) becomes an upstream layer under the scaffold: shim owns feature detection + fetch + bootstrap-host; scaffold consumes. |
| Admission                          | ADR-0002, `wit/deps/wasmos-admission/`, `crates/controller-allow-all/`       | Delivery does not bypass. Every workload passes through the manifest-declared controller after retrieval.                                     |
| Trust / signing                    | ADR-0006 §17-18 (Citadel, Fortunecookie)                                     | Manifest signature envelopes transport-side; verification wasmos-init-side against a trust root delivered via `environment`.                  |
| Resolver / graph                   | `crates/resolver/`, `crates/wasmos-capability/`, `crates/wasmos-graph/`      | Runs inside wasmos-init after delivery. Delivery has no role in provider selection. Per-machine snapshot cache (D4) memoizes resolver output. |
| Vendored artifacts                 | `dist/adapter-wasm-cm.component.wasm`, `dist/zerofs-wasm.component.wasm`     | Continue to ship vendored for provision-mode zero-network boot. Also addressable by digest through the CAS in D5.                             |

**Nothing on this list gets rewritten by the delivery layer.** The
delivery layer is the transport and cache substrate under contracts
that already exist.

## Phased implementation

Per design §17, in this order:

- **Phase D1** — Content-addressed transport.
    - Adopt: JS shim implementing `wasmos:bootstrap-host/artifact-
      source` via `fetch()` + Cache API. Feature detection,
      streaming compile, integrity verification. Distributed as a
      single content-addressed JS file.
    - Provision: filesystem-backed artifact cache in a new
      `crates/wasmos-artifact-cache/` crate implementing
      `host:artifact-fetch` host-side. Path layout per design
      §15.1. Corrected from an earlier draft that placed the cache
      in `crates/wasmos-runtime-provider/` — that crate is
      `no_std` and scoped to pre-boot engine provisioning; an
      artifact cache does I/O and is a runtime service, not
      pre-boot.
    - Both lanes share the digest normalization (`blake3:` /
      `sha256:`) and the fail-modes surface from
      `wit/deps/wasmos-bootstrap/bootstrap.wit:71-100`.
- **Phase D2** — Manifest codec and trust envelope.
    - JSON codec over `wasmos:manifest` record types (Rust and TS).
    - Signature envelope format (JWS chosen; COSE_Sign1 reserved).
    - Trust-root plumbing to wasmos-init via the `environment`
      bootstrap-host import.
    - Policy: signed-by-default; unsigned manifests accepted only
      when deployment policy declares them acceptable.
- **Phase D3** — Service Worker (adopt-mode only).
    - Cache-first for content-addressed URLs.
    - Network-first for the manifest URL.
    - Integrity re-verification of cached bytes.
    - Offline boot on warm cache; structured `configuration-load-
      failed` on cold cache offline.
    - Depends on D1.
- **Phase D4** — Wizer and per-machine snapshot cache.
    - Wizer wasmos-init first (deterministic Phases 1-4 init).
    - Per-machine cache of the resolver's output plus composed
      artifacts with imports bound (design §12.3). Adopt: IndexedDB
      per origin per manifest digest. Provision: filesystem next to
      the artifact cache.
    - Depends on ADR-0006 Phases 5-6 (resolver + graph representation).
- **Phase D5** — CDN topology and capability bundles.
    - Public CAS origin (`cas.wasmos.dev` or per-deployment).
    - Hosting recipes: self-hosted CAS, OCI registry backing.
    - Capability bundles as build-time manifest expansions.

**This ADR authorizes Phases D1-D2 immediately.** D3-D5 are sequenced
follow-ons.

Both host lanes (adopt / provision) land in parallel in D1. The
digest normalization and cache-hit-then-verify flow is implemented
once conceptually; the substrates differ (JS Cache API vs. Rust
filesystem) but the state machine and error surface are shared.

## Rationale

**The design is right and the tree is 80% of the way there.**
`wasmos:manifest` is already content-addressed with the fields
delivery needs. `host:artifact-fetch` already specifies the guest
contract with the exact host semantics ("verify hash before return,
consult multiple sources"). `wasmos-init` and `wasmos:bootstrap`
already specify the boot entry. `wasmos-runtime-provider` already
exists as the provision-mode seam. What is missing is the *host-side*
implementations of these interfaces, sequenced and named.

**Adopt and provision modes stay categorically distinct (ADR-0006
§4).** The delivery layer does not conflate them. Shared byte format;
separate transports. Documented explicitly rather than papered over.

**Trust and admission are not bypassed.** Ad-hoc loaders in the tree
today can and do skip signature verification and admission (nobody
has signed a manifest yet). Landing this ADR makes that a policy
decision — `signature-required` by default — rather than an emergent
gap. This closes an attack surface before it becomes an incident.

**The Component Model bootstrap ordering (design §11) resolves the
circular concern.** WasmCM as a CM provider is a component that
requires CM to load, but wasmos-init runs on core Wasm and picks the
CM provider (ADR-0006 Phase 8) before any component graph applies.
Delivery fetches whichever CM-provider digest the resolver names; it
does not participate in the selection.

**Wizer scope was overstated in the initial design draft.** Correcting
it here (design §12): the capability registry, scheduler, and audit
components are NOT safely snapshottable because their post-init state
depends on the resolver's per-machine output. Wizer wins for
services with machine-invariant post-init state (wasmos-init itself,
DuckLink/SQLink schema tables, logging codecs); the larger win comes
from per-machine snapshot caching of the resolved graph. D4
implements the latter as the primary optimization.

**Browser platform constraints are named explicitly (design §5.2,
§9).** CORS, CSP `'wasm-unsafe-eval'`, COOP/COEP for
`SharedArrayBuffer`, storage partitioning, quota eviction. These are
not addressable by clever design; they are constraints the delivery
layer must detect and report diagnostically.

## Consequences

**Positive:**

- Boot delivery becomes a shared subsystem instead of per-deploy
  reimplementation. New host lanes wire against the shim and
  provider substrate rather than inventing their own loader.
- The admission gate and trust root are on the delivery path by
  default. Unsigned or unadmitted components stop reaching the
  engine silently.
- The manifest is the single deployment description. Applications
  that reference `wasmos:manifest` on the runtime side reference
  the same shape at deploy time; no dual maintenance.
- The CM provider selection story becomes coherent end-to-end.
  Delivery fetches artifacts; wasmos-init picks the CM provider;
  neither layer knows about the other's decisions.
- Cache efficiency on repeat visits and warm-boot provision-mode
  starts becomes a first-class property, not an accident.
- Wizer and per-machine snapshot caching land against a defined
  scope rather than an aspirational "snapshot everything" list.

**Negative:**

- Substantial new work. D1 is the largest single delivery-layer
  landing: a JS shim (new package), a new `wasmos-artifact-cache`
  crate implementing the filesystem CAS on the provision side,
  and the digest-normalization + verify-and-cache state machine
  implemented on both lanes.
- The JS shim is a new distribution artifact. Its own trust story
  (loaded via SRI, hosted same-origin, or inlined) is a real thing
  that needs operational discipline. Design §10.4 names the
  mitigations but the operational rollout is on operators, not on
  code.
- Signed-by-default breaks any pre-existing unsigned-manifest
  deploy. The default is chosen deliberately — the alternative
  (default-unsigned, opt-in signing) is what created the drift
  this ADR fixes. Existing deploys need to either sign or declare
  `signature-required: false` explicitly at policy time.
- Storage-partitioning caveats mean first-visit latency across a
  fleet of origins is not improved. The delivery layer's cache
  wins accrue to repeat visits per origin. Communications with
  operators should not oversell this.

**Neutral:**

- The existing WIT contracts (`wasmos:bootstrap`, `wasmos:manifest`,
  `host:artifact-fetch`, `wasmos:bootstrap-host`) do not change
  shape. They gain host-side implementations.
- `crates/wasmos-runtime-provider/` gains an artifact-cache mode
  alongside its existing engine-selection responsibilities. This
  is additive, not a refactor.
- Vendored artifacts in `dist/` continue to ship for provision-
  mode zero-network boot. D5 makes them additionally addressable
  through the CAS; the vendored path remains.
- The `wit-js-bindgen` browser scaffold and per-deploy examples in
  `wasm-continuity/examples/` remain the consumer-facing entry
  points. They gain the shim as an upstream dependency rather than
  reinventing loader responsibilities.

## Missing services the design didn't call out explicitly

For completeness — the design maps these into the same delivery
substrate; each is a deployment concern the delivery layer surfaces
diagnostically but does not itself solve:

- **Registry authentication.** OCI registries and private CAS
  origins may require credentials. Delivery consumes credentials
  from `crates/wasmos-security/` (Citadel-backed) rather than
  reinventing a credential store.
- **Egress control.** Deployments may restrict which origins
  delivery may fetch from. Enforced by the host environment (CSP,
  outbound firewall) with a policy the delivery layer reads from
  the manifest and reports mismatches against.
- **Rate limiting and retry.** CDN throttling and transient
  network failures. Delivery implements bounded exponential
  backoff at the fetch layer; the retry budget is exposed to the
  bootstrap error surface as an `internal-error` with a structured
  cause after exhaustion.
- **Multi-region CAS.** A deployment served from multiple regions
  with local CAS replicas. Delivery consumes a list of origins in
  digest-resolution order; failover is at the fetch layer.
- **Compression.** Brotli at the CDN layer for HTTPS transport;
  transparent to streaming compilation. Explicitly not a
  compression scheme WasmOS defines.

None of these need their own subsystem. Each is a configuration
surface on the delivery layer named here so it does not resurface
as a scope-creep item mid-implementation.

## Deferred (from design §16 and by explicit scoping)

Explicitly out of scope for the initial implementation:

- Delta updates. Effectiveness on Wasm binaries is modest; ships as
  a phase only when measurement justifies it.
- Capability bundles beyond a build-time expansion helper.
- A Shared WasmOS Origin (PWA hosting multiple applications under
  one origin). Substantial threat model required; scoped as a
  future feature with security analysis, not a delivery-layer
  optimization.
- Automatic runtime-version selection. Applications pin the runtime
  transitively through the manifest's control-plane digest; no
  loose version negotiation.
- Push-based artifact prefetch (server-initiated). Prefetch is
  Service-Worker-driven and idle-time-only in D3.
- Cross-origin cache sharing. Ruled out by browser storage
  partitioning; no design-side workaround pursued.
