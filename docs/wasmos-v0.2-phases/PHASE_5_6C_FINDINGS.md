# Phase 5.6c Findings — WIT surface for `host:artifact-service@0.2.0`

**Scope.** WIT-only design proposal — canonical text, mirror-vs-canonical
placement, version-bump story, cognition adoption delta, and adopt-lane
positioning. Rust wiring / linker registration / cache substrate all
out of scope (5.6a/b territory).

**Reading order for the sibling 5.6 findings:**
5.6a (layout / crate lineup) → 5.6b (build+host wiring) → **this doc**
(WIT surface) → merged 8-step plan.

## 1. Existing surface — what's already in the tree

Four interfaces already touch "artifact bytes." None of them is what
cognition needs at runtime for name-based model loading with streaming;
they cover adjacent concerns.

| Package (path) | Address by | Shape | Scope | Fits 5.6? |
|---|---|---|---|---|
| `host:artifact-fetch@0.1.0` (`~/git/wasmos/wit/deps/host-artifact-fetch/fetch.wit`) | **digest** (`"blake3:…"`) | `fetch(digest) -> result<list<u8>, error>` | Admission (ADR-0002) — host MUST verify hash before return | No — digest-only, buffered, integrity-first. |
| `wasmos:bootstrap-host/artifact-source@1.0.0` (`~/git/wasmos/wit/deps/wasmos-bootstrap-host/host.wit:69`) | **name** | `resolve-bootstrap-artifact(name) -> result<list<u8>, artifact-error>` | Bootstrap only — pre-WasmCM, one-shot | No — deliberately "MUST stay primitive," not a runtime seam. |
| `host:bootstrap@0.1.0` (`~/git/wasmos/wit/deps/bootstrap/bootstrap.wit:14`) | **name** | `list-artifacts()`, `get-artifact(name) -> result<list<u8>, string>` | Embedder→control-plane handoff | No — one-shot handoff; the interface doc says "growth here is a smell." |
| `tegmentum:ocr-model-provider@0.1.0` (`wit/deps/tegmentum-ocr-model-provider/ocr-model-provider.wit`) | **name** | `load(name) -> result<list<u8>, model-error>` | Cognition Layer-2 provider seam (ADR-0004) | Closest semantic match, but this is a **Layer-2 provider**, not a Layer-1 host primitive — meant to be *satisfied* by whatever byte-source the host offers. |

**ADR-0002 (fc-admission) Open questions §Digest resolution** explicitly
calls out the gap: "Suggest opening a follow-up ADR (0003) to spec
`host:artifact-fetch`." That ADR was never opened; `host:artifact-fetch`
landed at 0.1.0 as digest-only. **Nothing in the tree today satisfies
name-based, streaming-capable, runtime artifact resolution.** That is
the surface 5.6c has to fill.

Cognition's inference providers already declare the aspiration with an
optional-requires:

```json
// crates/inference-provider-ort/provider-manifest.json
"requires": [
    "wasm:mvp", "host:onnx-runtime",
    "wasi:filesystem?",
    "host:artifact-fetch?"    // future — never wired
]
```

They currently load models via a `wasi:filesystem` preopen
(`crates/inference-provider-ort/src/lib.rs:34-45`). 5.6c is the WIT
that unblocks the `host:artifact-fetch?` slot at runtime rather than
at admission time.

## 2. Recommended canonical package — `host:artifact-service@0.2.0`

### 2.1 Namespace, version, home

**Package name.** `host:artifact-service@0.2.0`.

- Sibling to `host:artifact-fetch@0.1.0` in the same `host:*` root
  namespace — the "host-owned primitive" family. `wasmos:host/*`
  (websocket, http, kv, network) is a **different** family (uniform
  Layer-1 primitives per ADR-0004 §Layer-1); artifact resolution has
  a stronger family resemblance to the existing `host:` primitives
  (bootstrap, artifact-fetch, onnx-runtime, tvm-runtime) that
  cognition already imports.
- **Not** an extension of `host:artifact-fetch` (see §5 alternatives).
  Distinct concerns: `fetch` is admission-integrity by digest;
  `service` is runtime name-resolution with streaming and inspection.

**Version.** `0.2.0`.

- ADR-0007 nominally bumped `wasmos:host` to `0.2.0` — on disk every
  Layer-1 primitive under `wit/deps/wasmos-host/` still reads
  `package wasmos:host@0.1.0` (grep confirms: kv, websocket,
  invocation-context, network, grants-introspect all at 0.1.0).
  Treat "wasmos v0.2" as the ADR-0007 lineage the user's task named,
  not a live on-disk version.
- Landing new Layer-1 surface at `0.2.0` matches that lineage and
  keeps the "post-admission, post-bootstrap runtime surface" versionally
  distinguishable from the 0.1.0 admission-scoped `host:artifact-fetch`.
- Alternative: land at `0.1.0` for stricter symmetry with sibling
  primitives. Either is defensible; the ADR-0017 delivery framing
  reads more naturally at 0.2 because delivery *is* the next layer
  above admission.

**Canonical home.** Wasmos, at
`wit/deps/host-artifact-service/service.wit`. Rationale:

- ADR-0017 §"Existing tree → design mapping" already names the
  delivery layer as a wasmos subsystem; every artifact-source contract
  in that table lives in wasmos.
- ADR-0002 Item 12 explicitly reserved the ADR slot for
  `docs/adr/ADR-0003-artifact-fetch-interface.md` — the 5.6c WIT is
  what would populate an ADR-0003 sibling document.
- Consumers (cognition, fortunecookie's fc-admission-component) all
  vendor from wasmos — mirroring the `host:artifact-fetch@0.1.0`
  ownership model verbatim.

**Cognition mirror.** `wit-packages/host-artifact-service/wit/service.wit`.

- Mirrors the litert / onnx / tvm / executorch pattern
  (`wit-packages/host-*-runtime/wit/*.wit`).
- Byte-identical to wasmos canonical; drift-check via
  `diff wit-packages/host-artifact-service/wit/service.wit
       $WASMOS_ROOT/wit/deps/host-artifact-service/service.wit`
  (same pattern as `wit-packages/host-litert-runtime/wit/litert-runtime.wit`
  vs the litert-wasm sibling per 5.5c §2).
- Symlinked into `wit/deps/host-artifact-service/` for
  `cargo component build`'s WIT resolver.

### 2.2 Canonical WIT draft

```wit
package host:artifact-service@0.2.0;

/// Runtime artifact resolution — name → bytes, with optional
/// content-address integrity, streaming, and manifest inspection.
///
/// Layer-1 host primitive that Wasm providers import when they need
/// artifact bytes AT RUNTIME (post-bootstrap): model weights,
/// tokenizer bundles, per-workload fixture files, embedded blobs.
/// Complements the two neighbouring primitives:
///
///   - `host:artifact-fetch@0.1.0` — content-addressed, admission-
///     scoped (ADR-0002 fc-admission). Digest in, bytes out, host
///     verifies hash. Not name-based; not streaming.
///   - `wasmos:bootstrap-host/artifact-source@1.0.0` — name-based
///     but bootstrap-only (pre-WasmCM, one-shot, buffered). Its
///     docstring explicitly says "MUST stay primitive."
///
/// This is the missing runtime, name-based, streaming-capable primitive
/// the delivery layer (wasmos ADR-0017 Phase D1) implements host-side
/// and every cognition AI inference provider imports to load models.
///
/// The host owns the name → transport mapping: browser `fetch` +
/// Cache API, wasi:filesystem preopen, embedded blob, OCI registry,
/// HTTPS URL, or the manifest-declared workload artifacts
/// (`wasmos:manifest.workload-ref.artifact-name`). Providers see a
/// uniform surface.
///
/// ## Failure taxonomy
///
/// Deliberately aligned with `wasmos:bootstrap-host/artifact-error`
/// so a provider that fans out across both interfaces has one arm
/// switch. Growth beyond these five arms is coordinated across both
/// packages.
///
/// ## Streaming vs buffered
///
/// The `artifact` resource carries both shapes:
///   - `read()` — buffered, may fail with `resource-exhausted` on
///     host-configured size caps. Convenient for the small case.
///   - `open-stream()` — async `stream<u8>` pull. Mirrors
///     `wasmos:runtime/http-streaming.fetch` verbatim (same
///     `wit-bindgen 0.60` stream-return canonical ABI, same
///     `StreamResult::Cancelled` mid-body error surfacing).
///
/// The adopt lane (browser: `web/src/runtime/`) satisfies via the
/// Streams API on `Response.body`; the provision lane (native
/// wasmtime host) satisfies via a chunked filesystem/OCI reader.
/// Guests never observe the difference.
interface service {
    variant artifact-error {
        /// No source known to the host serves this name.
        not-found,
        /// Bytes were retrieved but integrity check (digest,
        /// signature) rejected them. Callers MUST NOT retry.
        integrity(string),
        /// Host-side transport failure (network, disk, permission).
        /// Callers MAY retry with backoff at their discretion.
        io(string),
        /// Artifact exists but exceeds a host-configured size limit.
        /// Callers that need unbounded reads MUST use `open-stream`.
        resource-exhausted,
        /// Anything the host cannot classify. Terminal for this
        /// name; the next fall-through source (if any) has already
        /// been consulted by the host before this arm is returned.
        internal(string),
    }

    /// Metadata for one artifact, without bytes. Analogous to
    /// `wasmos:bootstrap.artifact-descriptor` and
    /// `wasmos:manifest.workload-ref`; overlapping field set kept
    /// deliberately so tooling that walks all three surfaces shares
    /// one struct-shape assumption.
    record artifact-manifest {
        /// Name the caller passed to `lookup`.
        name: string,
        /// Content digest, `"<algo>:<hex>"` — typically
        /// `"blake3:..."` or `"sha256:..."`. Empty when the host
        /// did not compute one. When non-empty, the host has
        /// verified the returned bytes against it before ANY read
        /// verb returns.
        digest: string,
        /// Total size in bytes. Zero when unknown (streaming source
        /// without a Content-Length header).
        size: u64,
        /// Optional media-type hint (`"application/octet-stream"`,
        /// `"application/onnx"`, `"application/x-tflite"`).
        /// Providers ignore; tooling and diagnostics use.
        content-type: option<string>,
        /// Optional caller-facing role hint — mirrors
        /// `host:bootstrap.artifact-descriptor.role`. Free-form
        /// (`"model"`, `"tokenizer"`, `"config"`, `"labels"`).
        role: option<string>,
    }

    /// A resolved artifact. Owned by the host; dropping it releases
    /// any streaming resources still open on the host side. Manifest
    /// is available synchronously; bytes are pulled through the
    /// buffered or streaming read verbs.
    resource artifact {
        /// The metadata for this artifact — populated at `lookup`
        /// time. Cheap to call repeatedly; hosts MUST NOT do I/O.
        manifest: func() -> artifact-manifest;

        /// Buffered read: materialise every byte into one list.
        /// MAY fail with `resource-exhausted` if a host size cap
        /// applies. Prefer `open-stream` for anything above a few
        /// MiB (model bytes for Whisper-large, MobileNet-INT8, or
        /// tokenizer.json files are candidates).
        read: func() -> result<list<u8>, artifact-error>;

        /// Streaming read: pull a `stream<u8>` the caller drains.
        /// Errors mid-body surface as `StreamResult::Cancelled` on
        /// the reader per wit-bindgen 0.60 stream-return semantics
        /// (mirrors `wasmos:runtime/http-streaming.fetch` — same
        /// truncation/clean-EOF taxonomy).
        ///
        /// `async` because the CM stream-return canonical ABI
        /// requires it; guests drive under
        /// `wit_bindgen::spawn_local`.
        open-stream: async func() -> result<stream<u8>, artifact-error>;
    }

    /// Resolve a name to an artifact handle. Manifest is populated
    /// eagerly at lookup; bytes remain unfetched until `read` or
    /// `open-stream` fires — so an inference provider can call
    /// `lookup("encoder.onnx", "")` cheaply during bundle-shape
    /// probing without pulling model bytes.
    ///
    /// The `hint` string is opaque to this interface. Implementations
    /// MAY use it to prefer a source, a workload, or a version:
    ///   - `""` — host default resolution.
    ///   - `"workload:<name>"` — prefer this workload's manifest
    ///     scope (matches `wasmos:manifest.workload-ref`).
    ///   - `"cache-only"` — do not touch the network.
    ///   - `"digest:<algo>:<hex>"` — the caller already knows a
    ///     digest and wants the host to verify against it.
    ///
    /// Unrecognised hints MUST NOT trap; the host falls back to
    /// default resolution.
    lookup: func(name: string, hint: string)
        -> result<artifact, artifact-error>;

    /// Enumerate every name the host is willing to resolve. Powers
    /// diagnostics and bundle-shape autodetect — analogous to today's
    /// directory-listing probe in
    /// `inference-provider-ort/src/lib.rs:230+` that decides
    /// between "encoder+decoder shape" and "single-graph shape."
    ///
    /// The list is a snapshot. Hosts backing dynamic sources
    /// (a mutable OCI registry, a lazy CDN) MAY return a subset
    /// representing only artifacts they have already cached — this
    /// is not a discovery API, it is a "what do you know about
    /// right now" query.
    list: func() -> list<artifact-manifest>;
}

/// The world a component that satisfies `host:artifact-service`
/// exports (used by the provision-lane wasmos-runtime satisfier
/// crate and by the adopt-lane JS host shim's WIT projection).
world artifact-service-provider {
    export service;
}
```

### 2.3 Design decisions — load-bearing

Every decision here is documented so a later ADR-0003 draft can lift
them verbatim.

1. **Name-based, not digest-based.** The digest variant already exists
   at `host:artifact-fetch@0.1.0`. Cognition's inference providers
   probe `encoder.onnx` / `decoder.onnx` / `model.onnx` by NAME, not
   digest — the bundle-shape autodetect in `inference-provider-ort`
   is name-driven. Making digest the primary key would push a
   manifest-lookup burden onto every provider.

2. **Digest carried as optional metadata.** `artifact-manifest.digest`
   is an empty-string-when-absent field, not an `option<string>`.
   Mirrors `host:bootstrap.artifact-descriptor` verbatim so a
   provider walking either surface uses one code path. Hosts that
   compute a digest MUST verify bytes against it before any read
   verb returns — matching the `host:artifact-fetch` contract.

3. **Buffered AND streaming siblings on the same resource.** Both
   verbs on the `artifact` resource, not separate top-level `read`
   / `open-stream` funcs. Advantages: one lookup, two draw options;
   guest picks based on manifest.size. Same shape as
   `wasi:http/outgoing-handler`'s buffered vs streaming body pattern.

4. **Streaming shape mirrors `wasmos:runtime/http-streaming`
   verbatim.** Same async signature, same `stream<u8>` return, same
   `StreamResult::Cancelled` mid-body-error convention. A wasmos
   host that already implements http-streaming reuses its stream-
   pump machinery — 5.6c is not asking for a new streaming ABI.

5. **`hint` string is free-form.** Punts version-negotiation,
   workload-scoping, and cache-policy questions to conventions the
   host and guest agree on. Deliberately not enumerated so a v0.2.1
   host can grow new hints without a WIT bump. Same discipline as
   `host:artifact-fetch`'s "algo:hex" digest string.

6. **`list()` returns a snapshot, not a stream.** Enumeration is a
   diagnostic verb; the load case is `lookup`. If a caller wants
   push-based artifact enumeration, that is a follow-up capability
   — punting keeps 5.6c small.

7. **No `write` / `publish` verbs.** Delivery is one-directional
   (host → guest). A separate `wasmos:host/artifact-publish`
   capability is the right place for that concern; adding it here
   would blur read/write authorization.

8. **Failure taxonomy aligned with `wasmos:bootstrap-host`.** Five
   arms (`not-found`, `integrity`, `io`, `resource-exhausted`,
   `internal`). Same shape as the bootstrap sibling, superset by
   one arm (`resource-exhausted` added because runtime callers
   request larger artifacts than bootstrap does).

## 3. Which existing WIT does it MIRROR?

Three candidate mirror-points; the recommended shape borrows from
each in a specific place.

### 3.1 `wasi:http/outgoing-handler` — streaming body pattern
Cognition already vendors `wasi:http` transitively via `wasi:cli`.
The `outgoing-request` → `outgoing-response` shape with a
`stream<u8>` body is the canonical WIT stream-return idiom.
**Borrowed for:** `artifact.open-stream()` returning `stream<u8>`,
`StreamResult::Cancelled` for mid-body failures. Verbatim wire
convention.

### 3.2 `wasmos:runtime/http-streaming` — the wasmos-native mirror
`~/git/wasmos/wit/deps/wasmos-runtime/http-streaming.wit` (already
quoted above). Uses `async func` + explicit `stream<u8>` return +
eager response metadata + lazy body. **Borrowed for:** the exact
async signature; the "manifest is eager, bytes are lazy" split; the
truncation-vs-clean-EOF surfacing.

### 3.3 `host:bootstrap` — the metadata-record ancestor
`~/git/wasmos/wit/deps/bootstrap/bootstrap.wit:14-43`. The
`artifact-descriptor` record shape (`name`, `role`, `digest`,
`size`) is directly inherited by `artifact-manifest`. **Borrowed
for:** the field set. Adds one `content-type: option<string>` for
media-type hints — the ONLY delta.

### 3.4 What's NOT borrowed (and why)

- **`wasi:blobstore`.** Neither wasmos nor cognition vendors it;
  the container/object taxonomy adds vocabulary the artifact use
  case does not need (containers are namespaces; artifacts are
  named leaves).
- **`wasi:filesystem/preopens`.** Preopen-directory model conflates
  authority (which paths you may read) with resolution (name →
  bytes). Cognition's providers currently use it as a workaround;
  moving to artifact-service is the whole point of 5.6.

## 4. Cognition adoption WIT delta

Every world file that today imports `host:onnx-runtime` (or a sibling
runtime primitive) is a candidate to also import
`host:artifact-service`. Concrete lines to add in `wit/world.wit`:

| World | Line today | Line after 5.6 |
|---|---|---|
| `inference-provider` (line 50-53) | `import host:onnx-runtime/runtime@0.1.0;` | + `import host:artifact-service/service@0.2.0;` |
| `inference-provider-tvm` (71-74) | `import host:tvm-runtime/runtime@0.1.0;` | + `import host:artifact-service/service@0.2.0;` |
| `inference-provider-executorch` (100-103) | `import host:executorch-runtime/runtime@0.1.0;` | + `import host:artifact-service/service@0.2.0;` |
| `inference-provider-litert` (200-203) | `import host:litert-runtime/runtime@0.1.0;` | + `import host:artifact-service/service@0.2.0;` |
| `inflect-composed` (247-250) + siblings (`detect-composed`, `embedder-composed`, `gliner-ner-composed`, all `-composed-tvm[-webgpu]` variants) | `import host:onnx-runtime/runtime@0.1.0;` | + `import host:artifact-service/service@0.2.0;` |
| `ocr-model-provider` (598-600) | *(no primitive import — model bytes baked in via `include_bytes!`)* | Deprecatable — a new `ocr-model-provider-artifact-service` sibling exports the same seam and imports `host:artifact-service`. |

**Composed-world propagation.** `wac plug` lifts unresolved imports
from every plugged component up to the composed artifact's world, so
adding the import to `inference-provider*` alone is enough — every
`*-composed*` world inherits it transitively at compose time. The
concrete text-adds are in the four provider worlds; the composed-world
lines will regenerate.

**Provider-manifest.json delta** (per provider crate):

```diff
- "host:artifact-fetch?"
+ "host:artifact-service?"      // still optional — providers fall
                                // back to wasi:filesystem preopens
                                // when the host doesn't advertise
                                // the capability. Growth to
                                // required-once-all-embedders-wire-it
                                // is a v2 concern.
```

**Semantic-seam files unchanged.** `wit/inference.wit`,
`wit/embed.wit`, `wit/speech.wit`, `wit/vision.wit`,
`wit/ner.wit`, `wit/ocr.wit`, `wit/read.wit` all stay
byte-identical. The seam is stable per the M5→M10→M11 discipline;
5.6 preserves that.

## 5. Alternatives considered

### 5.1 Extend `host:artifact-fetch` to 0.2.0
Grow the existing package with `lookup(name)` + `artifact` resource
+ streaming verbs alongside the existing `fetch(digest)`.

**Pros.** Additive semver on a live package; one interface for
both admission and runtime consumers.

**Cons.**
- Mixes two orthogonal concerns (admission integrity vs runtime
  resolution) in one interface. ADR-0017 explicitly maps the two
  slots differently — admission → `host:artifact-fetch`, delivery
  → an implied name-based sibling that never got named.
- fc-admission consumers (the fortunecookie-side crate) would have
  to grow a `use` on the new types without wanting the runtime
  surface at all.
- Blurs the "one primitive per concern" ADR-0004 rule the sibling
  `host:*-runtime` family follows.

**Verdict:** rejected. Same reasoning ADR-0025 used to reject
extending `wasmos:host/http` with an `iroh://` URL scheme — the
right answer is a new primitive that composes, not a bloated
existing one.

### 5.2 Land under `wasmos:host@0.2.0`
Sibling to `wasmos:host/http`, `wasmos:host/websocket`,
`wasmos:host/kv`, `wasmos:host/network` at
`wit/deps/wasmos-host/artifact-service.wit`.

**Pros.** Aligns with the ADR-0004 Layer-1 uniform-primitive
discipline. Every existing `wasmos:host/*` cap is wired into every
wasmos-supplied world via `RuntimeLinkerBuilder` (ADR-0022); adding
a fifth sibling is one file plus one linker registration.

**Cons.**
- Diverges from the user's working name `host:artifact-service`.
- Departs from the sibling namespace pattern established by the
  other three "host:" primitives cognition already imports
  (`host:onnx-runtime`, `host:tvm-runtime`, `host:artifact-fetch`).
- The `wasmos:host/*` family is streaming/browser-parity-focused
  (per ADR-0007's history); artifact resolution has broader
  applicability than that lineage suggests.

**Verdict:** viable, but the sibling-to-`host:artifact-fetch`
argument in the canonical proposal is stronger. If wasmos decides to
consolidate the `host:*` namespace into `wasmos:host/*` in a later
migration, the artifact-service package moves with them — the
interface body is portable.

### 5.3 One WIT satisfies both native + browser (recommended)
`host:artifact-service@0.2.0` on both lanes. Browser satisfies via
`fetch()` + Cache API (ADR-0017 Phase D1 adopt); native satisfies
via `wasmos-artifact-cache` (Phase D1 provision).

**vs. a separate `browser:artifact-service` peer.** Rejected. The
`browser:webgpu` split exists because `navigator.gpu` is browser-
native and no comparable native primitive exists — the WIT is a
projection of a browser-only surface. Artifact resolution is
host-owned on both lanes; there is no "browser-native artifact API"
to project. `fetch()` is a transport the host uses to *satisfy*
the artifact-service; it does not need a WIT-level presence.

**Adopt lane concretely.** `web/src/runtime/artifact-service-impl.js`
(new) implements the WIT verbs — `lookup` → `fetch(url).then(r =>
new ArtifactHandle(r))`; `read` → `handle.response.arrayBuffer()`;
`open-stream` → `handle.response.body` (a `ReadableStream`) piped
into the CM stream lifter. Pattern is verbatim
`web/src/runtime/webgpu-host-impl.js` — one interface, one JS module,
`wit-js-bindgen` generates the boundary.

## 6. What this unlocks

- **Delivery-layer close-out.** ADR-0017 §Existing tree → design mapping
  row 3 currently reads "Delivery implements this host-side, both in
  the JS shim (D1 adopt) and in a new `crates/wasmos-artifact-cache/`
  crate (D1 provision)." Landing this WIT is what those two
  implementations satisfy.
- **fc-admission unblock.** The ADR-0002 Item 12 slot for
  `ADR-0003-artifact-fetch-interface.md` is filled by this WIT + its
  companion `host:artifact-fetch@0.1.0` — both proposals were noted
  as gaps by the same ADR.
- **Cognition adopt-lane bytes.** Removes the WASI-preopen dependency
  from `inference-provider-*` when the host advertises
  `host:artifact-service`; providers stop needing `wasi:filesystem` in
  the browser bundle.
- **Optional-requires becomes real.** Every existing
  `"host:artifact-fetch?"` line in cognition's provider-manifest.json
  files can flip to `"host:artifact-service?"` and start being
  satisfied. The optional-fallback ladder (preopen → fetch → service)
  becomes a real ladder in the resolver.

## 7. Open questions surfaced by this design

1. **`lookup(name, hint)` — is `hint` empty-string-when-none, or
   `option<string>`?** Chose empty-string for record-shape symmetry
   with `digest`. Reconsider if a v0.2.1 caller needs to distinguish
   "no hint" from "empty hint."
2. **`artifact-manifest.digest` — same question.** Empty-string chosen
   verbatim from `host:bootstrap.artifact-descriptor`. Consistency
   over ergonomics.
3. **Does `open-stream` need a byte-range parameter?** Current shape:
   full-stream from offset 0. A range parameter is additive to the
   resource method signature (`open-stream(range: option<byte-range>)`)
   without breaking existing callers. Punt to a v0.2.1 minor bump
   when a real byte-range consumer surfaces (Whisper decoder mmap of
   a 1 GiB weights file is a candidate).
4. **Does the resource handle need to survive continuity migration?**
   ADR-0025 §Continuity uplift asks the analogous question for
   `wasmos:host/network`. Recommendation: NO for v0.2.0 — an artifact
   handle is short-lived (open, drain, drop). Callers that survive
   migration re-`lookup`.
5. **Should `artifact-manifest` carry a `source: string` field for
   provenance?** Would let a caller distinguish
   "loaded from cache" vs "fetched from origin" vs "supplied by
   workload manifest." Punt — same argument as (3), additive later.
6. **Is `role: option<string>` overkill?** It's borrowed from
   `host:bootstrap.artifact-descriptor.role` verbatim. Removing it
   would break the "one struct-shape assumption" argument in §2.3.4.
   Keep.

## 8. Summary counts

- New WIT packages: **1** (`host:artifact-service@0.2.0`)
- Canonical location: `~/git/wasmos/wit/deps/host-artifact-service/service.wit`
- Cognition mirror: `wit-packages/host-artifact-service/wit/service.wit`
- Existing packages extended: **0** (additive; nothing existing
  changes shape)
- Existing packages this cohabits with: **3** (`host:artifact-fetch@0.1.0`,
  `wasmos:bootstrap-host/artifact-source@1.0.0`, `host:bootstrap@0.1.0`)
- Cognition worlds gaining a new `import` line: **4 providers**
  (`inference-provider`, `-tvm`, `-executorch`, `-litert`);
  composed worlds inherit transitively via `wac plug`
- Semantic seam files touched: **0** (`inference.wit`, `embed.wit`,
  `speech.wit`, `vision.wit`, `ner.wit`, `ocr.wit`, `read.wit` all
  unchanged)
- Alternatives rejected: **2** (extend `host:artifact-fetch` to 0.2.0;
  add a `browser:artifact-service` peer)
- Alternatives viable-but-not-recommended: **1** (put under
  `wasmos:host@0.2.0` alongside websocket/http/kv/network)
- ADR follow-up unblocked: **1** (`ADR-0003-artifact-fetch-interface.md`,
  reserved by ADR-0002 Item 12 and ADR-0017)

## Cited files (absolute paths for merge downstream)

- `/Users/zacharywhitley/git/wasmos/wit/deps/host-artifact-fetch/fetch.wit` — sibling primitive at 0.1.0, digest-only
- `/Users/zacharywhitley/git/wasmos/wit/deps/wasmos-bootstrap-host/host.wit` — bootstrap-only name-based sibling
- `/Users/zacharywhitley/git/wasmos/wit/deps/bootstrap/bootstrap.wit` — `artifact-descriptor` record borrowed for manifest shape
- `/Users/zacharywhitley/git/wasmos/wit/deps/wasmos-runtime/http-streaming.wit` — streaming ABI mirrored verbatim
- `/Users/zacharywhitley/git/wasmos/wit/deps/wasmos-manifest/types.wit` — `workload-ref.artifact-name` — the manifest-side name the `hint` field references
- `/Users/zacharywhitley/git/wasmos/docs/adr/ADR-0002-fc-admission-integration.md` — Item 12 reserves the ADR-0003 slot this WIT populates
- `/Users/zacharywhitley/git/wasmos/docs/adr/ADR-0017-wasmos-delivery.md` — §"Existing tree → design mapping" and Phase D1 are what this WIT closes out
- `/Users/zacharywhitley/git/wasmos/docs/adr/ADR-0025-identity-addressed-transport.md` — extend-vs-emulate precedent (Option C rationale mirrored here)
- `/Users/zacharywhitley/git/cognition/wit/world.wit` — 4 provider worlds to add the import line to (lines 50, 71, 100, 200)
- `/Users/zacharywhitley/git/cognition/wit/deps/tegmentum-ocr-model-provider/ocr-model-provider.wit` — closest existing semantic model, currently a Layer-2 provider seam
- `/Users/zacharywhitley/git/cognition/crates/inference-provider-ort/provider-manifest.json` — has the `"host:artifact-fetch?"` optional-requires slot that flips to `"host:artifact-service?"`
- `/Users/zacharywhitley/git/cognition/crates/inference-provider-ort/src/lib.rs:34-45` — the WASI-preopen mode this WIT displaces at runtime
- `/Users/zacharywhitley/git/cognition/docs/litert-wasm-phases/PHASE_5_5C_FINDINGS.md` — 8-step-order template this 5.6 fold reuses
