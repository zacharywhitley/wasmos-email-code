# FC-0008 — Component Distribution

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** FC-0002, FC-0003, FC-0005, FC-0006
- **Enables:** FC-0010, FC-0012

## Abstract

This document specifies how FortuneCookie components referenced by a
manifest are resolved, transported, cached, and integrity-checked. It
defines the supported reference schemes, the fetch pipeline, caching
semantics, and offline-mode behaviour.

Distribution is entirely a mechanical concern — no policy decisions are
delegated to the distribution layer. Every fetched component is
authenticated against the cryptographic hash carried in the manifest;
the distribution channel is untrusted by construction.

## Motivation

Embedding every component in every cookie is wasteful. The same
`time-window` component appears in millions of cookies; the same
`github-team` resolver appears in every organisation's cookie fleet.
References let cookies share:

- **Bytes.** One cache entry serves N cookies.
- **Verification work.** Signature validation on the reused component
  is amortised across those N cookies.
- **Auditing.** A change to a reused component is a single artifact to
  review, not N inline copies.

The Merkle-style hash commitment in the manifest (FC-0003
`component-decl.id`) means references need no trust in the transport.
Distribution is a fetch pipeline, not a security boundary.

## Reference schemes

Version `0.1` defines three schemes. Runtimes SHALL support at least
`oci://`. `cas://` and `https://` are OPTIONAL.

### `oci://`

An OCI-compatible registry. The reference SHALL be a digest-pinned
descriptor. Mutable tags (`:latest`, `:v1`) are rejected during host
admission (FC-0006 §Immutable references).

```
oci://<host>[:<port>]/<repo>@sha256:<digest>
```

Examples:

- `oci://registry.example.com/fc/time-policy@sha256:9f0e…`
- `oci://ghcr.io/example/fc/github-team@sha256:1a2b…`

The fetched artifact SHALL be an OCI image whose only layer is the
raw WebAssembly Component binary. Media type
`application/vnd.wasm.component.v0` (registered here; see §Media types).
Multi-layer, multi-arch, or index-style artifacts are rejected —
`.fc` references name a single deterministic component.

Authentication to the registry is a runtime configuration concern.
FortuneCookie does not carry credentials, and the manifest MUST NOT
carry credentials in `metadata` or elsewhere.

### `cas://`

Content-addressable storage. The scheme is transport-agnostic; the
runtime resolves the CAS identifier through configuration. The
reference form:

```
cas://<store-id>/<hash-algorithm>/<hex-digest>
```

Example:

- `cas://internal-cache/sha256/9f0e…`

`store-id` names a runtime-configured CAS backend (S3 bucket, IPFS
node, an in-memory cache in tests). The runtime resolves it to a byte
stream; hash comparison happens after fetch as with every other
scheme.

`cas://` is the recommended scheme for internal networks and for
CI-driven verification pipelines that already sit atop content-
addressed storage.

### `https://`

A plain HTTPS URL. The reference SHALL specify a URL whose response
body is the raw WebAssembly Component binary. Query strings and
fragments are permitted but MUST NOT influence the hash (the runtime
hashes the response body, not the URL). The response `Content-Type`
SHOULD be `application/wasm` or the registered
`application/vnd.wasm.component.v0`; runtimes SHALL accept
`application/octet-stream` as a fallback.

Redirects are followed to a runtime-configured maximum (recommended:
3). Redirect targets are not restricted to any specific host; the
manifest's hash defends against redirect abuse.

`https://` references are permitted primarily for testing and for
integrations with content-addressed CDNs. Production deployments
SHOULD prefer `oci://` or `cas://`.

## Fetch pipeline

Regardless of scheme, resolution proceeds identically:

```
┌───────────────────────────────────────────────┐
│ 1. Cache lookup by component-id (SHA-256)    │
├───────────────────────────────────────────────┤
│ 2. If miss: fetch via scheme                  │
├───────────────────────────────────────────────┤
│ 3. Hash the fetched bytes                     │
├───────────────────────────────────────────────┤
│ 4. Compare to manifest-declared component-id  │
├───────────────────────────────────────────────┤
│ 5. On match: cache write, return bytes        │
├───────────────────────────────────────────────┤
│ 6. On mismatch: integrity-error, discard      │
└───────────────────────────────────────────────┘
```

Step 3 is unconditional — a cache hit is also hashed to defend against
cache corruption. Step 6 is an `integrity-error` per FC-0005; the whole
verification fails and the bad bytes SHALL NOT be cached.

### Fetch timeout and retry

Runtimes SHALL apply a per-reference fetch timeout (recommended
default 10 s) and MAY retry transient failures. Non-transient failures
(HTTP 4xx, registry authentication failure, DNS resolution failure)
SHALL NOT be retried. Recommended retry policy: at most 2 retries with
exponential backoff, starting at 200 ms.

Total resolution time across all references in a manifest SHALL be
bounded by a runtime-configured budget (recommended default 30 s).
Exceeding the budget is a `resolution-error`.

## Caching

Referenced components SHOULD be cached. The cache key is the
`component-id` (SHA-256 digest). Because identity is content-
addressed, cache correctness is automatic — different bytes have
different keys.

### Cache scope

Caches MAY be:

- **Per-verification**, discarded after each verification.
- **Per-process**, shared across all verifications in one runtime
  instance.
- **Shared**, backed by a filesystem or content-addressed store and
  reused across processes and hosts.

FC-0008 mandates none of these. A runtime running an interactive
verifier will typically use a per-process cache; a large-scale
verification service will use a shared cache.

### Cache eviction

Content-addressed caches never need coherence — an entry is either
correct or absent. Eviction policy is entirely a resource-management
concern: recommended defaults are 1 GiB total size and 30 days
inactivity, whichever comes first.

### Cache poisoning

Because step 3 of the fetch pipeline is unconditional, a poisoned
cache entry causes an `integrity-error` on next use, and the entry
SHALL be discarded. Cache poisoning is not a security incident — it is
a corrupted-cache incident, and the fetch pipeline heals it
automatically.

### Negative caching

Runtimes MAY cache `resolution-error` outcomes briefly (recommended
maximum 60 s) to avoid a stampede against a failing registry. Negative
cache entries MUST expire quickly to accommodate operator fixes.

## Offline mode

Some deployments verify cookies with no network access — air-gapped
environments, on-device verification. Offline mode is a runtime
configuration flag with the following behaviour:

- All references SHALL be resolved from a locally-configured cache.
- A cache miss is a `resolution-error`. No fetch is attempted.
- `oci://` and `https://` references remain valid in the manifest but
  are resolved through the local cache; they SHALL NOT fall back to
  network resolution.
- Cache-warmup tooling (an issuer SDK, an offline-bundle format) is
  out of scope for this RFC.

Runtimes SHOULD surface a distinct "offline resolution failure"
observability signal so operators can diagnose an incomplete bundle.

## Media types

FC-0008 registers (or reserves for registration) the following IANA
media types:

| Media type                              | Purpose                              |
| --------------------------------------- | ------------------------------------ |
| `application/vnd.fortunecookie+cbor`    | `.fc` artifact (FC-0002).            |
| `application/vnd.wasm.component.v0`     | Bare WebAssembly Component binary.   |

Runtimes SHOULD accept the fallbacks:

- For `.fc`: `application/octet-stream`.
- For components: `application/wasm` and `application/octet-stream`.

## OCI supply-chain considerations

Because `oci://` is the recommended production scheme, a few points
warrant emphasis:

- **Registries do not authenticate cookie signers.** A component
  signed by a trusted signer, pushed by anyone, remains authentic. A
  component pushed by a trusted principal but signed by no one is
  useless. Trust decisions are on cookies, not on registries.
- **Sigstore / cosign attestations MAY be attached** as OCI artifact
  referrers. FC-0008 does not require them; a component's identity is
  its hash. Attestations are an operational aid for auditing what a
  component *does*, not for authorising its execution.
- **Registry authentication is separate from cookie authentication.**
  Runtimes SHOULD store registry credentials in a broker-managed
  secret (FC-0010) rather than in ambient environment variables.

## Rate limits and quotas

A malicious or misconfigured issuer can push a manifest with hundreds
of references, forcing the verifier to fetch a great deal of data.
Runtimes SHALL enforce:

- A maximum number of references per manifest (recommended default
  256; FC-0002 pins this figure for envelope version 0x01).
- A maximum total fetch size per verification (recommended default
  128 MiB).
- A per-source concurrency cap (recommended default 4 concurrent
  fetches to a single host).

Exceeding any of these is a `resolution-error`. The absence of a
denial-of-service defence at the distribution layer forces every
verifier to invent one; centralising them here is defensive by
default.

## Interaction with delegation

Ancestor cookies in a delegation chain (FC-0007) are also resolved
through the distribution layer, addressed by their cookie id. FC-0008
treats them identically to referenced components:

- A cookie id can be resolved via `oci://`, `cas://`, or `https://`.
- The fetched bytes are canonical envelope bytes; the runtime
  re-hashes and re-verifies.
- Ancestor cookies benefit from the same cache.

Delegation-chain resolution shares the per-verification fetch budget
with component resolution — a deeply-delegated cookie carries the
combined cost.

## Determinism

A verification is fully deterministic in offline mode: every fetch is
a cache lookup, and the cache is stable. In online mode, non-
determinism appears only via fetch failures. A component whose
`component-id` matches its declared hash is deterministically the
same bytes regardless of where they came from.

## Security considerations

- The distribution channel is untrusted. Every guarantee comes from
  the manifest's hash commitment and the manifest's signature (FC-
  0006). A compromised registry cannot forge an accepted component.
- Negative caching MUST NOT extend to `integrity-error` outcomes — a
  future correct fetch could recover the situation and negative
  caching would obscure the recovery.
- Rate limits are load-bearing. Without them a single verification can
  turn into a large network burst; with them, a well-formed cookie
  produces bounded work.
- HTTPS URLs are not validated for hostname reputation. The runtime's
  network egress policy (FC-0010's `wasi:http` broker) is the
  authoritative filter for what hosts a verification is allowed to
  reach.

## Open questions

- Should FC-0008 define a **bundle format** (a single `.fcbundle` file
  packaging a cookie plus all its referenced components) for offline
  distribution and air-gapped verification?
- Should **partial fetch** be a first-class concept — fetching only the
  interfaces exported by a component? WebAssembly Components are
  typically small enough that partial fetch is unnecessary today.
- Should `cas://` names be normalised (e.g., always lowercase hex) to
  prevent accidental cache-key drift?
- Are there **preferred registries** the ecosystem should coordinate
  around, and if so, how does that not become a centralisation risk?

## References

- FC-0002 — Artifact Format.
- FC-0003 — Manifest Schema.
- FC-0005 — Execution Model.
- FC-0006 — Signature and Evidence Model (§Immutable references).
- FC-0007 — Delegation Semantics.
- OCI Distribution Specification — <https://github.com/opencontainers/distribution-spec>.
- Sigstore — <https://www.sigstore.dev/>.
