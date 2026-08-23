# ADR 0028 — `host:artifact-service@0.2.x` — runtime, name-based, streaming artifact resolution

- **Status:** Accepted (2026-08-23); @0.2.1 additive follow-up landed (2026-08-23)
- **Date:** 2026-08-23
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0002-fc-admission-integration.md` §Open questions §Digest resolution — the ADR that flagged "Suggest opening a follow-up ADR (0003) to spec `host:artifact-fetch`" and named the runtime-side name-based gap this ADR fills,
  `docs/adr/ADR-0004-portable-adapter-owns-capability-semantics.md` — the "one primitive per concern" principle this ADR observes by *not* extending `host:artifact-fetch`,
  `docs/adr/ADR-0007-websocket-capability.md` — the aspirational `wasmos:host@0.2.0` lineage this ADR sits parallel to (this ADR does not require that parent lineage to land),
  `docs/adr/ADR-0017-wasmos-delivery.md` §Consequences — `wasmos-runtime-provider` "gains an artifact-cache mode alongside its existing engine-selection responsibilities"; this ADR is the WIT face that mode exposes,
  `docs/adr/ADR-0027-bootstrap-linker-builder-hook.md` — the `with_linker_builder(Arc<dyn LinkerBuilder<HostState>>)` hook that satisfier crates register through,
  `wit/deps/host-artifact-fetch/fetch.wit` — the sibling `@0.1.0` package this one deliberately does not extend,
  `wit/deps/wasmos-bootstrap-host/host.wit:69` — the `wasmos:bootstrap-host/artifact-source@1.0.0` interface whose failure taxonomy this ADR mirrors arm-for-arm,
  `wit/deps/host-artifact-service/service.wit` — the WIT this ADR describes

## Context

Wasmos ships three artifact-adjacent surfaces today, each with a specific
scope, and none satisfies runtime name-based lookup with streaming reads
— the workload every AI inference provider actually needs:

- **`host:artifact-fetch@0.1.0`** (`wit/deps/host-artifact-fetch/fetch.wit`) —
  content-addressed. Callers pass a `"blake3:..."` / `"sha256:..."`
  digest; host resolves and returns bytes after verifying the hash.
  Buffered `list<u8>` only; no `stream<u8>`. Designed for admission
  controllers and verify pipelines (ADR-0002 fc-admission), not for
  runtime name-based probes like `lookup("encoder.onnx")`.
- **`wasmos:bootstrap-host/artifact-source@1.0.0`**
  (`wit/deps/wasmos-bootstrap-host/host.wit:69`) — name-based, but
  bootstrap-only (pre-WasmCM, one-shot, buffered). The docstring
  explicitly says "MUST stay primitive." Not usable from a
  runtime-instantiated component-model guest.
- **`wasmos:manifest.workload-ref.artifact-name`**
  (`wit/deps/wasmos-manifest/`) — a *reference* in the workload manifest,
  not a runtime retrieval verb. The host reads workload-refs at admission
  time; guests never touch them at runtime.

The gap is a runtime, name-based, streaming-capable primitive that:

1. Lets a running Wasm guest ask the host for artifact bytes by name
   (`"model.onnx"`, `"tokenizer.json"`, `"piper-voice.onnx"`).
2. Supports both buffered (`read`) and streaming (`open-stream`) reads,
   so multi-hundred-MiB model bytes do not have to materialise as one
   `list<u8>` on the guest side.
3. Carries the manifest cheaply — `manifest()` returns the descriptor
   before any bytes are pulled, so bundle-shape probes are free.
4. Has a failure taxonomy arm-for-arm compatible with the existing
   `wasmos:bootstrap-host/artifact-error`, so a guest that fans out
   across both interfaces has one match statement.

ADR-0017 (wasmos-delivery) already envisions the host-side machinery:
`wasmos-runtime-provider` "gains an artifact-cache mode alongside its
existing engine-selection responsibilities," with FsCache /
MemoryCache / Composed / HTTP sources reachable through an
`ArtifactSource` trait. What's missing is the WIT face those sources
expose to guests. This ADR is that face.

## Decision

Define `host:artifact-service@0.2.0` as a new Layer-1 primitive at
`wit/deps/host-artifact-service/service.wit`. Interface: single
`service` with `lookup(name, hint) -> result<artifact, artifact-error>`,
`list-artifacts() -> list<artifact-manifest>`, and an `artifact` resource
carrying `manifest()` and `read() -> result<list<u8>, ...>`. Failure
taxonomy: `not-found | integrity(string) | io(string) |
resource-exhausted | internal(string)` — arm-for-arm identical to
`wasmos:bootstrap-host/artifact-error`.

v0.2.0 is **buffered-only**. `open-stream: func() -> result<stream<u8>,
artifact-error>` is a **v0.2.1 additive follow-up**, pending
stabilisation of the wit-bindgen async runtime story across guest
ecosystems (wit-bindgen 0.41's generator emits code that references
`wit_bindgen_rt::async_support::*` items whose ABI does not match
wit-bindgen-rt 0.44's `async_support` module — a version-bump gap,
not a design gap). Downstream consumers that pattern-match on the
`resource-exhausted` arm should treat it as terminal in v0.2.0; the
`open-stream` alternative arrives in v0.2.1.

Package version `@0.2.0` distinguishes this runtime surface from the
`@0.1.0` admission surface at `host:artifact-fetch`, and matches the
aspirational `wasmos:host@0.2.0` lineage ADR-0007 named.

The host-side satisfier lands as a new crate
(`wasmos-artifact-service-host` or a module in `wasmos-runtime-provider`)
that:

- Exposes `add_to_linker::<T: HostArtifactService>(&mut Linker<T>, get)`.
- Backs the WIT by adapting the existing `wasmos-artifact-cache::ArtifactSource`
  trait (FsCache / MemoryCache / Composed / HTTP via
  `wasmos-artifact-cache-http`). Name → digest lookup routes through
  `wasmos-artifact-resolver` walking the current `DeploymentManifest`.
- Wires `open-stream` on top of `ArtifactSource::populate` or an
  additive `stream(digest)` method on the trait.

Embedders register the satisfier via the ADR-0027
`BootstrapOptions::with_linker_builder(Arc<dyn LinkerBuilder<HostState>>)`
hook — no wasmos runtime-core changes required.

### Scope

This interface serves **model bytes and side-input bytes** — the
weights, tokenizer bundles, and fixture files an inference provider
loads at runtime. It does **NOT** carry composed `.wasm` component
bytes; those continue to load via `Component::from_file` (native) or
`fetch('/adopt/*.wasm')` (browser). Keeping component-load outside
this surface preserves `wasmos_runtime::boot::parse_manifest_from_wasm(&[u8])`
API stability and keeps the introduction of this package strictly
additive.

## Rationale

### Why not extend `host:artifact-fetch@0.1.0`?

Two orthogonal concerns collapsed into one interface would violate
ADR-0004's "one primitive per concern" principle:

- **Content-address vs name-address are different admission stories.**
  `host:artifact-fetch` is admission-scoped by construction (ADR-0002).
  The digest is a pre-verified capability token: the caller already
  proves it's entitled to bytes hashing to `X`. A runtime name lookup
  cannot carry that proof — the name might resolve to different bytes
  in different workload scopes, or resolve to nothing at all.
- **Streaming semantics differ.** `host:artifact-fetch` is buffered
  because admission decisions are made on complete envelopes.
  Streaming an admission envelope is a category error. A runtime
  service that fetches multi-hundred-MiB model weights *requires*
  streaming.

Growing `fetch.wit` with `lookup` + `stream<u8>` would create a
"kitchen-sink" package the admission consumers can't reason about
and the runtime consumers pay for whether they use it or not. New
sibling package is the right shape.

### Why not extend `wasmos:bootstrap-host/artifact-source`?

The docstring on that interface says "MUST stay primitive." It is
called exactly once, from the wasmos bootstrap loop, before WasmCM
exists. Making it also serve runtime guests would require the
bootstrap loop to survive as a runtime dependency — inverting the
current design, in which bootstrap runs once and exits.

### Why not `wasmos:host/artifact-service@0.2.0`?

The `wasmos:host@0.2.0` package (ADR-0007) is aspirational — no
package by that name exists in the tree today. Making this ADR
depend on establishing that package first would delay the useful
work behind an unrelated ADR. `host:` prefix matches the pattern
`host:artifact-fetch`, `host:onnx-runtime`, `host:inspect` already
use, and the `host:` namespace is where downstream consumers already
look for Layer-1 primitives.

### Why `@0.2.0`, not `@0.1.0`?

`@0.2.0` distinguishes the runtime name-based surface from the
`@0.1.0` admission digest-based surface at `host:artifact-fetch`.
The version bump signals "different concern, same era" — the two
packages sit in the same tree and were designed together, but they
serve orthogonal callers. Anyone importing both sees at a glance
which is admission and which is runtime.

## Consequences

- **`wasmos-runtime-provider` grows a module** (or a sibling crate)
  satisfying the new interface. Additive; no changes to the existing
  engine-selection surface. Delivery layer machinery already in flight
  (ADR-0017 Phase D1) is the natural home for this work.
- **Embedders register the satisfier** via `with_linker_builder`
  (ADR-0027). No changes to `bootstrap::init` or `System`.
- **Bootstrap remains untouched.** `wasmos:bootstrap-host/artifact-source`
  keeps its "MUST stay primitive" invariant.
- **`host:artifact-fetch@0.1.0` remains unchanged.** Admission
  consumers are unaffected.
- **A follow-up crate rename** may consolidate the eventual
  `wasmos-artifact-service-host` under an umbrella `wasmos-delivery`
  crate as ADR-0017's Phase D1/D2 land — deferred.
- **Downstream consumers** (cognition's inference providers, per the
  cognition-side `docs/wasmos-v0.2-phases/` fold plan) can begin
  importing the WIT once this ADR lands.

## Alternatives considered

1. **Extend `host:artifact-fetch` to `@0.2.0`.** Rejected — mixes
   admission-scoped digest surface with runtime name surface; violates
   one-primitive-per-concern; forces admission consumers to depend on
   streaming machinery.
2. **New `host:model-loader` interface, AI-specific.** Rejected —
   this is a *generic* artifact-retrieval primitive; naming it
   after one use case (AI models) forecloses reuse for fixtures,
   configs, embedded blobs.
3. **Push responsibility into `wasi:blobstore`.** Rejected —
   `wasi:blobstore` targets object-storage semantics (mutable buckets,
   put/delete/list-buckets). The wasmos primitive is read-only,
   name-based, single-scope. Wrong shape.
4. **Adopt-lane JS shim only, no WIT.** Rejected — the provision
   lane needs the same primitive; a WIT-mediated surface is the only
   way both lanes speak the same interface.

## Rollout

1. Land the WIT (`wit/deps/host-artifact-service/service.wit`) and this
   ADR in one PR against `main`. (This PR.)
2. Follow-on PR: `wasmos-artifact-service-host` crate + example under
   `examples/` showing a `HostState` registering the service via
   `BootstrapOptions::with_linker_builder(...)` and a guest driving
   `lookup(name).read()` end-to-end.
3. Downstream (cognition) begins importing the WIT byte-identically
   into its provider worlds — direct commit, tracked in the cognition
   `docs/wasmos-v0.2-phases/` fold plan.
4. **@0.2.1 addition (landed 2026-08-23):** `artifact-manifest.source:
   option<string>` — diagnostics-only field, none-by-default. Downstream
   consumers rebuild guest bindings; JS satisfiers emit `none` unless a
   provenance token is available (browser FetchBackend has no natural
   source distinction until Cache API integration lands).

## Open questions

- **`lookup(name, hint)` — is `hint` empty-string-when-none, or should
  it be `option<string>`?** Draft chose empty-string to match the
  `artifact-manifest.digest` pattern and keep the codegen surface
  smaller. Reversible before the ADR is Accepted.
- **`artifact-manifest.digest` — same question.** Empty-string chosen
  for the same reason. Reversible.
- **`open-stream` shape for v0.2.1.** Landing as
  `open-stream: func() -> result<stream<u8>, artifact-error>`.
  Whether it also carries a `byte-range` option
  (`open-stream(range: option<byte-range>)`) is deferred to v0.2.2 —
  no current consumer has surfaced a range-read requirement.
- ~~**`artifact-manifest.source: string` provenance field**
  (`"cache"` / `"origin"` / `"workload-manifest"`)? Deferred to
  `@0.2.1`; guests currently do not branch on provenance.~~
  **Landed in @0.2.1 (2026-08-23)** as `source: option<string>` —
  free-form, host-populated, none-by-default. Guests still do not
  branch on it; diagnostics + bundle-shape tooling that walks
  `list-artifacts()` do. See WIT file for canonical values. Note:
  adding a field to a record is a wire-ABI break, so the `@0.2.1`
  patch-bump is a slight abuse of semver conventions — future
  additive record changes should consider `@0.x.0` minor bumps
  instead.
- **Push-based artifact enumeration** (stream-based `list-artifacts`)?
  Snapshot chosen for `@0.2.0`; stream enumeration is a follow-up
  capability if the discovery surface needs pagination.

## References

- WIT: `wit/deps/host-artifact-service/service.wit`
- Motivating gap: `docs/adr/ADR-0002-fc-admission-integration.md`
  §Open questions §Digest resolution ("Suggest opening a follow-up
  ADR (0003) to spec `host:artifact-fetch`")
- Delivery mapping: `docs/adr/ADR-0017-wasmos-delivery.md` §Consequences
- Linker registration: `docs/adr/ADR-0027-bootstrap-linker-builder-hook.md`
- Failure-taxonomy sibling: `wit/deps/wasmos-bootstrap-host/host.wit:69`
