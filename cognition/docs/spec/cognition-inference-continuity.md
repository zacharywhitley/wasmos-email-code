# Cognition Inference Continuity

## Detailed Design and Implementation Specification

Status: draft, 2026-09-07.
Author: Tegmentum Cognition maintainers.
Depends on: `docs/spec/cognition-llm-runtime.md`,
`docs/spec/cognition-tri.md`,
`docs/spec/cognition-model-package-format.md`,
`~/git/wasm-continuity/docs/design-preemption-and-lifecycle.md`.

---

# 0. One-paragraph pitch

An in-flight inference — a partially generated LLM completion, a
half-decoded diffusion trajectory, a paused ASR pass — can freeze
its live runtime state (KV cache, sampler seed, decode cursor,
grammar automaton position, stop-criteria running string) into a
signed, versioned envelope; ship that envelope from the browser
to a wasmtime backend (or the reverse); and resume generation on
the destination without re-firing the target, re-tokenizing the
prompt, or losing the seed's determinism. The substrate that
transports and fences the envelope already ships in
`~/git/wasm-continuity/`; the LLM-runtime-side snapshot surface
already ships in `cognition-llm` §1.7 (`Session::snapshot` /
`Session::restore`). This document specifies the bridge — the
projection of a Cognition `Session` onto
`wasm_continuity::Snapshotable`, the envelope contents, the
fencing / reconciliation semantics, and the manifest-side
declaration that surfaces continuity as a first-class deployment
capability.

---

# 1. Motivation

## 1.1 The client-server split is not a runtime choice

Today's cognition packages pick between three deployment shapes
at authoring time:

- **All-browser** — the guest wasm imports a JS-side ORT
  satisfier (`onnx-runtime-web`) and runs inference in the tab.
  Fast start, no network round-trip, but the tab's device caps
  the throughput and the tab's lifecycle caps the workload.
- **All-server** — the guest calls a backend endpoint that owns
  the model. Predictable throughput, but every token pays the
  network cost and the browser cannot participate at all.
- **Hybrid, pre-split** — some capabilities pinned to browser,
  others pinned to server, wired statically through the wac
  composition.

None of these lets the runtime **move a mid-flight inference**
between browser and server based on live conditions:

- Battery falls below a floor while a long completion is running.
- The tab goes background and JSPI stalls.
- The user pins a larger model whose weights only live on the
  server.
- The server hits a queue depth ceiling and wants to shed work
  back to the browser.
- The workload is a short prefill + long decode, and the
  operator wants prefill remote (cheap on the GPU) with decode
  local (latency-sensitive, keeps the audio path warm).

Every one of these is a mid-flight relocation, not a start-time
decision.

## 1.2 The primitives already exist

Two substrates in the neighborhood already do most of the work:

- `wasm-continuity` — the freeze/fence/transport substrate.
  Ships `Snapshotable`, `Substrate::freeze_and_commit`,
  `wasm-continuity-engine-browser` (browser-side freeze via a
  workload-exported `snapshot()` function),
  `wasm-continuity-preemption-wasmtime` (server-side yield
  hook), `wasm-continuity-transport-http` (the envelope wire).
- `cognition-llm` §1.7 — every `Session` implementation exposes
  `snapshot(&self) -> Result<Vec<u8>, EngineError>` and a paired
  `restore` that consumes bytes produced by the same
  `EngineModel`. `PrefixCache`, `SamplerPipeline`, and
  `StopChecker` all carry `Serialize`/`Deserialize` today.
  `fork_via_snapshot` is literally an in-process
  freeze-and-restore, just at the process boundary rather than
  the wire boundary.

The gap is the bridge crate that plugs these two into each other
plus the manifest surface that surfaces the capability for
discovery.

---

# 2. Goals

- Move an in-flight `Session` from a Cognition package running
  in one wasm host to a Cognition package running in another,
  without re-firing the target model or losing determinism
  guarantees §1.7 established.
- Surface **continuity capability** as a first-class field on
  `CmpManifest` so a scheduler / resolver / user can query "does
  this package support handoff?" before committing to a routing
  policy.
- Compose with existing artifact distribution (`--xet-store` +
  browser Xet cache): a destination that has the same
  content-addressed weights already loaded skips model re-fetch.
- Compose with `Grammar` / `StopChecker` / `SamplerPipeline` so
  a mid-generation handoff resumes with the SAME grammar
  automaton position, the SAME stop-criteria running string, and
  the SAME sampler seed — no drift.
- Deliver a two-instance conformance harness (mirror of
  `wasm-continuity-handoff-demo`) so any engine adapter can
  self-certify continuity support.

## 3. Non-Goals

- Cross-engine handoff (llama.cpp source → ORT destination) is
  out of scope for Phase 0. `Session::snapshot` is
  engine-scoped by §1.7; a cross-engine mapping requires an
  engine-independent snapshot format, which is a separate
  design.
- Cross-tokenizer handoff. The destination MUST hold the same
  tokenizer bytes (verified by the tokenizer identity TRI) as
  the source.
- Preemption. Phase 0 assumes cooperative freeze — the workload
  is between token events when the freeze fires. Preemptive
  freeze (interrupt mid-decode) is a Track #1 upgrade covered
  by `wasm-continuity`'s own preemption story.
- Speculative decoding mid-migration. A frozen draft path is
  discarded on freeze; decode resumes at the last verified token
  on the destination.

---

# 4. Existing pieces this design binds to

| Layer | Where it lives | What it gives us |
|---|---|---|
| `Snapshotable` trait | `wasm-continuity` `snapshotable.rs:100` | The freeze/hydrate contract the bridge implements. |
| `ContinuityEnvelope` | `wasm-continuity` `envelope.rs:251` | The signed, versioned wire form (body + integrity digest). |
| `EnvelopeBody` | `wasm-continuity` `envelope.rs:57` | Carries `workload_id`, `source_generation`, `component`, `logical_state`, `resource_state`, `effect_state`, `capability_requirements`. |
| `Substrate::freeze_and_commit` | `wasm-continuity-driver` | Seals a running workload into an envelope, fenced by `Generation`. |
| `BrowserContinuityEngine` | `wasm-continuity-engine-browser` | The reach-through from a `WebAssembly.Instance` — expects a workload-exported `snapshot(): Uint8Array`. |
| `wasm-continuity-preemption-wasmtime` | wasmtime linker yield hook | The server-side counterpart. |
| `wasm-continuity-transport-http` | HTTP `EnvelopeChannel` | The wire the browser ↔ backend pair uses. |
| `Session::snapshot` / `Session::restore` | `cognition-llm` `engine.rs:204` §1.7 | Engine-scoped snapshot/restore bytes — the payload the bridge folds into `logical_state`. |
| `PrefixCache` | `cognition-llm` `prefix_cache.rs:85` | KV cache abstraction with in-memory + OPFS backends. Snapshot is already Serialize. |
| `SamplerPipeline` / `SamplerStage` | `cognition-llm` `sampler.rs` | Pure-data sampler chain; Serialize+Deserialize. |
| `StopChecker` / `StopCriterion` | `cognition-llm` `stop_criteria.rs` | Composed stop-terminator with running-string state. Already carries the running-generated count. |
| `Grammar` | `cognition-llm` `types.rs:500` | GBNF automaton input — grammar state (current node in the automaton) is engine-specific and rides inside `Session::snapshot` bytes. |
| Xet CAS artifact scheme | this session's `--xet-store` work | Content-addressed weights — same digest resolves from either side of the handoff. |

---

# 5. Conceptual model

```text
┌─────────────────────────────────────────────────────────────┐
│  Source host (e.g. browser tab)                             │
│                                                             │
│   Session::generate(...)                                    │
│     │                                                       │
│     │  ─ produces tokens 1..N                               │
│     ▼                                                       │
│   ┌─── continuity checkpoint fires ───┐                     │
│   │                                    │                    │
│   │  bridge.freeze(session)            │                    │
│   │    → LogicalState { engine_bytes,  │                    │
│   │                     sampler,       │                    │
│   │                     stop_checker,  │                    │
│   │                     position }     │                    │
│   │    → ContinuityEnvelope            │                    │
│   │                                    │                    │
│   └──────────────┬─────────────────────┘                    │
│                  │                                          │
│                  ▼                                          │
│         wasm-continuity-transport-http                      │
│                  │                                          │
└──────────────────┼──────────────────────────────────────────┘
                   │  POST /continuity/handoff
                   ▼
┌─────────────────────────────────────────────────────────────┐
│  Destination host (e.g. wasmtime backend)                   │
│                                                             │
│   preflight:                                                │
│    - envelope_version supported?                            │
│    - component identity matches? (§7.1)                     │
│    - tokenizer identity matches? (§7.2)                     │
│    - artifact digest resolvable? (Xet CAS lookup)           │
│                                                             │
│   bridge.hydrate(envelope) → Session                        │
│     ├── EngineModel::new_session(same weights)              │
│     ├── session.restore(engine_bytes)                       │
│     └── session.attach_sampler / stop_checker               │
│                                                             │
│   session.generate(next_input, options) — continues at N+1  │
└─────────────────────────────────────────────────────────────┘
```

The key claim: token N+1 on the destination is bit-identical to
what the source would have produced if the freeze hadn't
happened. Determinism holds when:

- Same weight bytes (verified via §7.3 digest match).
- Same tokenizer bytes (§7.2).
- Same sampler seed (rides in `LogicalState`; §6.3).
- Grammar / stop-checker state fully captured (§6.4, §6.5).

## 5.1 Session — the migration unit

A **session** is one live decode against one model. It is NOT a
model, and it is NOT a package. Multiple sessions can share the
same loaded model on either side.

A session's identity across the wire is
`(WorkloadId, source_generation)`. The bridge chooses
`WorkloadId::from_uuid(session.id)` — sessions carry a UUID
already for tracing.

## 5.2 Bridge crate — `cognition-continuity`

New crate:

```text
crates/cognition-continuity/
    src/
        lib.rs             ← Snapshotable impl on SessionState
        state.rs           ← the projected LogicalState shape
        identity.rs        ← ComponentIdentity derivation from CmpManifest
        preflight.rs       ← destination-side compatibility checks
        bridge.rs          ← the freeze / hydrate seams
        transport.rs       ← thin wrapper on wasm-continuity-transport-http
```

Deps:

- `cognition-llm` (Session, PrefixCache, SamplerPipeline,
  StopChecker, EngineModel, Grammar)
- `cognition-manifest` (CmpManifest, ArtifactRecord, capability
  TRIs)
- `wasm-continuity` + `wasm-continuity-driver` (Snapshotable,
  Substrate, LogicalState, Envelope)
- `wasm-continuity-transport-http` (browser ↔ server wire)

The crate is `no_std`-portable at the trait-impl layer so it can
compile to wasm32-wasip2 for guest-side freeze. The transport
adapter is gated behind a `transport-http` feature so a caller
who plugs a different envelope channel (iroh, TCP,
websocket-with-Xet-CAS-side-channel) doesn't drag reqwest in.

---

# 6. `LogicalState` projection

`wasm-continuity`'s `LogicalState` is an opaque encoding-tagged
byte blob. The bridge projects a Cognition session onto a
concrete inner shape — versioned, forward-compatible.

## 6.1 Top-level shape

```rust
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CognitionSessionState {
    /// Schema version — 1 today. Bumped alongside any wire
    /// change; hydrate refuses versions it doesn't understand.
    pub version: u32,

    /// The `EngineModel` identity this session was created
    /// against. §5.3 identity check.
    pub model_ref: cognition_llm::ModelRef,

    /// The tokenizer identity that produced the token stream.
    /// §7.2 hydration check.
    pub tokenizer_ref: cognition_llm::TokenizerRef,

    /// Content digest of the underlying weight artifact.
    /// Redundant with `model_ref` when the model is
    /// digest-pinned, but a destination that resolves via Xet
    /// CAS wants this at the top level so the preflight scan
    /// is one field-lookup, not a TRI parse.
    pub artifact_digest: cognition_model::Digest,

    /// The runtime blob `Session::snapshot()` produced. Opaque
    /// to the substrate; interpreted only by
    /// `Session::restore` on the destination.
    pub engine_bytes: Vec<u8>,

    /// The engine-independent semantic snapshot — sampler
    /// chain, stop criteria, generation options, current
    /// position. `Session::snapshot` MAY duplicate some of
    /// this internally; the outer copy is authoritative for
    /// the destination's plumbing.
    pub semantic: SemanticState,
}
```

## 6.2 Semantic state

```rust
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SemanticState {
    /// The prompt as encoded token ids at the moment of freeze
    /// — every id already committed to the KV cache. The
    /// destination validates this against its own tokenizer's
    /// forward pass on `prompt_text` before restoring, if
    /// `prompt_text` is present (§7.2 belt-and-braces).
    pub prompt_ids: Vec<u32>,

    /// The raw prompt text, if the caller opted in. Absent by
    /// default (adds up to a few KB and is redundant when
    /// tokenizer identity is verified).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_text: Option<String>,

    /// Tokens generated after the prompt, in decode order. The
    /// last token is the one whose logits produced token N; the
    /// destination re-uses it as the seed for token N+1's
    /// forward pass.
    pub decoded_ids: Vec<u32>,

    /// The pipeline `Session::generate` was configured with.
    pub options: cognition_llm::GenerationOptions,

    /// Canonical sampler chain — engines translate to native
    /// APIs the same way they do fresh.
    pub sampler_pipeline: cognition_llm::SamplerPipeline,

    /// Snapshottable stop-criteria state. This is the piece the
    /// destination fast-forwards: `n_generated` is preserved,
    /// `running` string is preserved, so `StopString`
    /// suffix-match continues across the boundary.
    pub stop_checker: StopCheckerSnapshot,

    /// Grammar automaton position, when GBNF is active. Opaque
    /// bytes owned by whichever grammar engine the source used;
    /// the destination MUST speak the same grammar-engine
    /// version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grammar_state: Option<Vec<u8>>,

    /// Snapshot of prefix-cache metadata: which prefix key the
    /// KV cache was built from, plus the source's belief about
    /// prefix hit / miss on the last generate call. Advisory
    /// on the destination — it re-checks its own prefix-cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix_hint: Option<PrefixHint>,
}
```

`StopCheckerSnapshot` is a straightforward `#[derive(Serialize,
Deserialize)]` companion to today's `StopChecker` fields:

```rust
pub struct StopCheckerSnapshot {
    pub criteria: Vec<cognition_llm::StopCriterion>,
    pub n_generated: u32,
    pub running: String,
}
```

`PrefixHint` records `(key, hit_len_tokens)` so the destination
skips prefill for tokens the shared prefix cache already covers.

## 6.3 Determinism envelope

Bit-identical continuation requires the same random-number
stream. Two paths:

- **Greedy or grammar-forced** — no PRNG involvement; identical
  by construction.
- **Sampled** (`SamplerStage::Dist { seed }`) — the seed is
  carried in `sampler_pipeline`; the destination re-instantiates
  with the same seed. What's NOT preserved automatically: the
  PRNG's internal position after N draws. Two engines can
  produce different sequences from the same seed after the same
  number of draws if their PRNG loops differ. §12.1 covers the
  conformance check for this.

Recommendation for Phase 0: destinations MUST document the PRNG
they use, and cross-engine handoff (out of scope in Phase 0) is
gated on PRNG identity. Same-engine handoff (llama.cpp ↔
llama.cpp, both compiled to different wasm targets) is safe by
construction because llama.cpp's sampler is deterministic.

## 6.4 Grammar state

Grammar state lives inside `engine_bytes` for the current-engine
implementations that thread grammar through the native sampler
chain (llama.cpp). The outer `grammar_state` field exists for
future engines whose grammar layer is external to the sampler.

Phase 0: outer field always None. Phase 1 (out of scope):
grammar-engine-specific serialization.

## 6.5 Stop-criteria fast-forward

The critical property: `StopString { strings: ["<end>"] }`
matching by suffix over the running-decoded text must not
re-trigger just because the destination restarts the checker
with `n_generated: 0`. The snapshot preserves both `n_generated`
and `running`, so `StopChecker::step` on the destination behaves
identically to what the source would have observed on token
N+1.

Test vector (mandatory for conformance): freeze at token N with
`running = "hello <en"`, transmit, restore, feed "d>" as the
decoded delta for token N+1 → `Some(FinishReason::Stop)` MUST
fire on the destination on that exact step.

---

# 7. Compatibility preflight

Before hydrating, the destination runs `preflight(&envelope)`.
Every check below MUST pass; a failing check aborts with a
typed `PreflightError` variant so the source can decide whether
to retry, split, or refuse.

## 7.1 Component identity

`ContinuityEnvelope::body.component` is a `ComponentIdentity`
carrying `(namespace, name, version, digest)`. The bridge
derives this from the source's `CmpManifest`:

```
ComponentIdentity {
    namespace: cmp.package.namespace,
    name:      cmp.package.name,
    version:   cmp.package.version,
    digest:    cmp.package.digest,       // set at pack time
}
```

Destination refuses if:

- Different namespace/name/version (soft-swap not supported in
  Phase 0).
- Different digest AND the destination's policy is
  `RequireIdenticalPackage` (default). Policies
  `AllowMinorVersion`, `AllowSamePackageAnyDigest` are opt-in
  per §11.

## 7.2 Tokenizer identity

`SemanticState::tokenizer_ref` MUST resolve on the destination
to a tokenizer whose vocabulary hash matches the source's
(compared via
`cognition_tokenizer::get_identity().vocabulary_hash`).
Mismatch aborts with `PreflightError::TokenizerMismatch` —
resuming against a different tokenizer would silently corrupt
every generated token.

Belt-and-braces: when `prompt_text` is present, the destination
optionally re-tokenizes it and asserts the token stream matches
`prompt_ids`. Disabled by default (adds latency); enabled by
`ContinuityPolicy::verify_prompt_retokenize = true` for callers
who want the extra assurance at handoff time.

## 7.3 Artifact digest

`CognitionSessionState::artifact_digest` MUST resolve on the
destination. The bridge queries the destination's artifact
resolver (§6 of cognition-model-package-format) in this order:

1. Local Xet CAS — the fast path when both sides share a Xet
   store or the destination has cached the artifact.
2. Local pack — the destination has a `.cognition` archive with
   `path=models/…` carrying the bytes.
3. External resolver (upstream HF, peer swarm) — fallback,
   costs a full fetch.

If none resolve, preflight aborts with
`PreflightError::ArtifactUnavailable { digest }`. The source
uses this to fall back to "ship the artifact too" (a heavier
handoff mode; §9.4).

## 7.4 Engine version

`Session::snapshot`'s output is engine-versioned (§1.7 says
"engines SHOULD prepend a magic + version"). The bridge adds a
higher-level engine tag to `CapabilityRequirements`:

```
CapabilityRequirement::EngineIdentity {
    name:    "cognition-ggml-adapter",
    version: "0.4.2",
}
```

Destination refuses if it can't provide an engine whose name +
compatible-version-range matches.

## 7.5 Generation counter

The envelope's `source_generation: Generation` is authoritative:
a duplicate envelope (same source_generation on the source)
lands twice on the destination, and reconciliation MUST refuse
the second. `wasm-continuity`'s `FenceGuard` handles this
already; the bridge just threads it through.

---

# 8. `Snapshotable` implementation

```rust
impl wasm_continuity::Snapshotable for CognitionSessionSnapshot {
    fn workload_identity() -> wasm_continuity::ComponentIdentity {
        // Populated at build time from the crate's own
        // package.name + Cargo.toml version. Component-scoped,
        // not session-scoped — component identity travels with
        // the code, not with any one run.
        wasm_continuity::ComponentIdentity::from_static(
            "cognition-continuity",
            env!("CARGO_PKG_VERSION"),
        )
    }

    fn encoding() -> wasm_continuity::LogicalEncoding {
        // Payload is JSON internally for schema evolution
        // ergonomics; envelope integrity digest is over the
        // canonical form. Callers who need CBOR pass
        // `LogicalEncoding::Cbor` and swap serialize.
        wasm_continuity::LogicalEncoding::Json
    }

    fn current_version() -> u32 {
        CognitionSessionState::SCHEMA_V1
    }

    fn snapshot_state(&self) -> wasm_continuity::LogicalState {
        let bytes = serde_json::to_vec(&self.state).expect("infallible");
        wasm_continuity::LogicalState {
            version: Self::current_version(),
            encoding: Self::encoding(),
            bytes,
        }
    }

    fn hydrate(
        state: &wasm_continuity::LogicalState,
    ) -> Result<Self, wasm_continuity::HydrateError> {
        // Version-aware decode.
        match state.version {
            CognitionSessionState::SCHEMA_V1 => {
                let decoded: CognitionSessionState =
                    serde_json::from_slice(&state.bytes)?;
                Ok(Self { state: decoded })
            }
            other => Err(wasm_continuity::HydrateError::UnsupportedVersion(other)),
        }
    }
}
```

The trait impl is intentionally boring — it's a serialization
wrapper. The interesting work is `bridge::freeze_session` and
`bridge::restore_session`, which are what
`snapshot_for_freeze` / `restore_and_resume` ultimately drive.

---

# 9. `Bridge` API

## 9.1 Source side

```rust
pub struct SourceBridge<'a> {
    substrate: &'a wasm_continuity_driver::Substrate,
    fence: &'a wasm_continuity_fencing::FenceGuard,
}

impl<'a> SourceBridge<'a> {
    /// Freeze `session` into a sealed envelope. Ready to hand
    /// to a transport.
    pub fn freeze(
        &self,
        manifest: &cognition_manifest::CmpManifest,
        session: &dyn cognition_llm::Session,
        semantic: SemanticState,
    ) -> Result<wasm_continuity::ContinuityEnvelope, FreezeError>;
}
```

`freeze` composes:

1. `session.snapshot()` → engine-scoped bytes.
2. Wrap in `CognitionSessionState { engine_bytes, semantic, model_ref,
   tokenizer_ref, artifact_digest, ... }`.
3. `Substrate::freeze_and_commit` under `fence` → seals the
   envelope with `ContinuityEnvelope::integrity`.
4. Attach `CapabilityRequirement::EngineIdentity` +
   `ComponentIdentity`.

## 9.2 Destination side

```rust
pub struct DestinationBridge<'a> {
    substrate: &'a wasm_continuity_driver::Substrate,
    engine:    &'a dyn cognition_llm::LlmEngine,
    policy:    ContinuityPolicy,
}

pub struct HydratedSession {
    pub session:  Box<dyn cognition_llm::Session>,
    pub semantic: SemanticState,
}

impl<'a> DestinationBridge<'a> {
    /// Preflight + hydrate. On success, the caller resumes by
    /// calling `session.generate(next_messages, semantic.options)`.
    pub fn restore(
        &self,
        envelope: wasm_continuity::ContinuityEnvelope,
    ) -> Result<HydratedSession, RestoreError>;
}
```

`restore` composes:

1. `envelope.verify_integrity()` (from `wasm-continuity`).
2. `preflight(&envelope, &self.policy)` (§7).
3. Resolve model bytes via §7.3 flow.
4. `EngineModel::new_session(model)`.
5. `session.restore(&state.engine_bytes)`.
6. Cross-verify semantic state (§7.2 optional retokenize).

## 9.3 Errors

```rust
pub enum FreezeError {
    Snapshot(cognition_llm::EngineError),
    Substrate(wasm_continuity::SubstrateError),
    Serialize(serde_json::Error),
}

pub enum RestoreError {
    EnvelopeIntegrity(wasm_continuity::EnvelopeError),
    Preflight(PreflightError),
    ModelLoad(cognition_llm::EngineError),
    Restore(cognition_llm::EngineError),
    TokenizerRetokenize { at_position: usize, source: u32, dest: u32 },
}

pub enum PreflightError {
    UnsupportedEnvelopeVersion { found: u32, supported: u32 },
    ComponentMismatch { source: ComponentIdentity, dest: ComponentIdentity },
    TokenizerMismatch { source_hash: Digest, dest_hash: Digest },
    ArtifactUnavailable { digest: Digest },
    EngineIdentity { need: String, have: Vec<String> },
    GenerationReplay { workload: WorkloadId, generation: Generation },
}
```

## 9.4 Fallback: ship-the-artifact mode

When §7.3 fails on the destination (no local copy, no reachable
CAS), the source falls back to embedding the artifact bytes in
the envelope as a `ResourceState::InlineArtifact`. Increases the
wire size dramatically (weights are the point of Xet); reserved
for the case where the two sides are actually disconnected from
a shared CAS and the caller wants to eat the cost anyway.

Policy: `ContinuityPolicy::allow_inline_artifact = false` by
default. Enabling it is an explicit choice.

---

# 10. Manifest surface — the `[continuity]` section

`CmpManifest` grows one optional section:

```toml
[continuity]
supports = ["session"]                # what freeze granularity
handoff  = ["browser->wasmtime",      # transport pairs proven
            "wasmtime->browser",
            "wasmtime->wasmtime"]
policy = "same-package"               # RequireIdenticalPackage default
inline-artifact = false               # §9.4 opt-in
schema-version = 1                    # CognitionSessionState::SCHEMA_V1
engine-identity = "cognition-ggml-adapter@0.4"
```

Semantics:

- **`supports`** — granularity. Phase 0 ships only `"session"`
  (per-Session freeze). Future values: `"pipeline"` (freeze a
  whole wac composition), `"batch"` (freeze a
  `ContinuousBatcher`'s active-request set).
- **`handoff`** — declared transport pairs the author has tested
  against. Not a hard gate — a caller CAN try an untested pair
  — but resolver policy can prefer packages that declare the
  pair they're routing to.
- **`policy`** — default preflight strictness. Overridable at
  the destination.
- **`inline-artifact`** — §9.4.
- **`schema-version`** — `CognitionSessionState` schema the
  package was written against. Older schemas run through the
  `wasm-continuity` version-aware hydrate chain.
- **`engine-identity`** — engine + compatible-version range the
  destination needs.

Validation: `CmpManifest::validate` adds a check that
`[continuity]` fields are internally consistent (e.g. every
`handoff` entry parses as `<src>-><dst>`, both sides are known
hosts).

---

# 11. Capability resolution

`cognition-resolver::CapabilityResolver` gains a
`ContinuityPolicy` field:

```rust
pub struct ContinuityPolicy {
    /// When the caller prefers local completion and continuity
    /// is available, the resolver picks the local-runtime
    /// candidate even if a remote candidate scores higher on
    /// throughput.
    pub prefer_local: bool,
    /// Rescore boost given to packages that declare the exact
    /// `handoff` pair the caller is routing (`browser->wasmtime`
    /// when the runtime is a browser and the fallback is a
    /// wasmtime backend).
    pub handoff_pair: Option<(String, String)>,
    /// Reject candidates whose `schema-version` isn't in the
    /// destination's supported range.
    pub require_schema: Option<u32>,
}
```

A resolver decision that picks a continuity-supporting
implementation over a static one records the reason in the
`Selection::plan.rationale` field so `cognition explain` shows
"chose X because continuity supported" — same shape §49
established for the CLI diagnostic surface.

---

# 12. Transport

Phase 0 wires `wasm-continuity-transport-http` — POSTs the
sealed envelope to a caller-supplied endpoint, receives a
`HandoffAck { accepted: bool, dest_generation: Generation }`.

The endpoint is a `wasmtime`-hosted destination running
`cognition-continuity`'s `DestinationBridge` behind an HTTP
listener; the response body is the `HandoffAck` on success, a
`PreflightError`-shaped JSON on refusal.

The reverse direction (wasmtime → browser) uses the same shape
in reverse: the wasmtime side POSTs to a browser-side endpoint
exposed via a service worker + shared BroadcastChannel, or a
WebSocket the browser client keeps open. The wasmtime side runs
`wasm-continuity-transport-http`'s client; the browser side
runs a `wasm-continuity-transport-http`-shaped server.

Future transports:

- **iroh** (peer-to-peer) — cognition already lands iroh via
  `cognition-swarm`; adding it here is a `[transport-iroh]`
  feature on `cognition-continuity`.
- **BroadcastChannel** (browser → browser worker) — handoff
  from a foreground tab to a service worker without leaving the
  origin.

## 12.1 PRNG conformance test

Test vector every engine adapter ships (`cognition-conformance`
gains a `continuity` module):

1. Fresh source session, seed=42, greedy=false, prompt="hi".
2. Generate 4 tokens.
3. `freeze` → serialize → deserialize → `restore` on the same
   host (in-process handoff — no network).
4. Generate 4 more tokens.
5. Fresh reference session, same seed, same prompt, generate 8
   tokens in one shot.
6. Assert the concatenated token sequence from steps 2+4 equals
   the reference sequence from step 5.

Any adapter that fails this is not conformant. This is the
"determinism after freeze/restore" bar — the whole design is
worthless without it.

---

# 13. Security

- **Envelope confidentiality**: `ContinuityEnvelope` is NOT
  encrypted by default. `logical_state.bytes` contains the KV
  cache, which is derived from the prompt — treat it as
  containing the prompt for classification purposes. Callers
  shipping over untrusted transports MUST wrap in TLS (HTTP
  transport does this at the socket layer) or add
  envelope-level encryption via a `wasm-continuity` extension.
- **Envelope integrity**: `ContinuityEnvelope::integrity`
  covers the body. `verify_integrity` runs first on the
  destination. A tampered envelope fails preflight before any
  bytes are trusted.
- **Replay protection**: `(WorkloadId, source_generation)` is
  the anti-replay key. FenceGuard on the destination refuses
  duplicate submissions.
- **Cross-tenant handoff**: envelopes carry no tenant identity
  today. Multi-tenant deployments MUST tag envelopes at the
  transport layer and enforce tenant scoping there.
- **Artifact substitution**: the digest match in §7.3 gates
  substitution. A destination that resolves `artifact_digest`
  via an untrusted resolver (attacker-controlled Xet server)
  must independently verify the sha256 before feeding bytes to
  `EngineModel::load`. cognition-model's load path already does
  this; the design just requires it.

---

# 14. Phased rollout

## Phase 0 — Bridge crate + same-host round-trip (~1 week)

Deliverables:

- `cognition-continuity` crate at the shape §5.2 sketches.
- `Snapshotable` impl for `CognitionSessionSnapshot`.
- `SourceBridge::freeze` / `DestinationBridge::restore`.
- Same-host round-trip test (`fork_via_snapshot` equivalent
  going through the wasm-continuity envelope).
- Mock-engine conformance test proving determinism (§12.1).

Acceptance: freeze at token N, restore, generate through token
2N; assert byte-identical sequence vs a single-shot reference.

## Phase 1 — Cross-host handoff via HTTP (~1-2 weeks)

Deliverables:

- `wasm-continuity-transport-http` wired.
- `cognition-continuity-server` — a thin wasmtime host binary
  that opens an HTTP listener, runs `DestinationBridge`.
- CLI verb `cognition continuity handoff <target-url>` for
  ad-hoc migration testing.
- Real-engine conformance (`cognition-ggml-adapter`
  self-handoff, cognition-tvm-llm-adapter self-handoff).

Acceptance: `cognition-ggml-adapter` in Node ↔
`cognition-ggml-adapter` in Wasmtime round-trip determinism.

## Phase 2 — Browser lane + manifest surface (~1 week)

Deliverables:

- `cognition-continuity-browser` — thin wrapper around
  `wasm-continuity-engine-browser`.
- Browser panel gains a "Move to backend" button that fires a
  freeze + POST.
- `CmpManifest::continuity` section validation.
- `CapabilityResolver::ContinuityPolicy` integration.

Acceptance: web/`web/src/runtime/…` panel starts a completion,
mid-decode migration lands on a demo wasmtime backend, stream
resumes to the same panel via a websocket-back-channel.

## Phase 3 — Batch + pipeline continuity (~2 weeks)

- Freeze a whole wac composition's live state (multi-component).
- `ContinuousBatcher` snapshotting.
- Cross-engine mapping story (deferred design).

Out of scope for this doc.

---

# 15. Open questions

1. **PRNG portability across wasm targets**. llama.cpp's
   sampler ships a specific PRNG; wasmtime's + Node's V8's
   wasm implementations should produce bit-identical output for
   the same seed + same draw count, but this is worth
   asserting under CI on both targets before Phase 0 ships.

2. **KV cache format stability across engine minor versions**.
   `Session::snapshot` output includes engine-internal
   layout. A minor-version llama.cpp bump COULD churn the KV
   layout. §7.4 gates on engine name+version, but a compatible
   range would need per-engine version compatibility promises.

3. **Grammar automaton position outside the engine**. Phase 0
   assumes grammar rides inside `engine_bytes`. If a future
   grammar library sits between the engine and the sampler
   (e.g. an outboard GBNF engine), the outer `grammar_state`
   field carries its state — but two grammar libraries speaking
   the same GBNF file may produce non-portable automaton
   positions. Cross-library grammar handoff is deferred.

4. **Multi-second stalls during freeze**. Freezing a large KV
   cache to serialized JSON is O(KV size). For 32k-context
   prompts on Llama-3 that's tens of MB of allocation. Might
   need a streaming freeze path. Track in Phase 1 profiling.

5. **Should `SemanticState::decoded_ids` carry the LOGITS at
   position N (last decode)?** Would let the destination
   re-sample without a forward pass, at the cost of ~200 KB
   per handoff (vocab size × f32). Trade-off deferred to
   Phase 1 measurement.

6. **Handoff-driven `.cognition` archives**. Should
   `cognitionc pack` bundle a matched
   `cognition-continuity-server` binary alongside a package
   when `[continuity].handoff` declares `wasmtime`? Convenient
   for turnkey deployment; scope creep vs the pack tool's
   current shape.

---

# 16. References

- `docs/spec/cognition-llm-runtime.md` §1.7 —
  `Session::snapshot` / `Session::restore` and the KV-cache
  persistence semantics this design consumes.
- `docs/spec/cognition-tri.md` — capability TRI + WIT contract
  identities that ride in `EnvelopeBody::capability_requirements`.
- `~/git/wasm-continuity/docs/design-preemption-and-lifecycle.md`
  — the freeze / lifecycle model this bridge consumes.
- `~/git/wasm-continuity/crates/wasm-continuity-handoff-demo/`
  — the two-instance handoff harness the conformance layer
  mirrors.
- `~/git/wasm-continuity/crates/wasm-continuity-engine-browser/`
  — the browser-side reach-through pattern the browser-lane
  crate wraps.
- `docs/spec/cognition-model-package-format.md` §Artifact
  location schemes — the `xet:` vs `path:` split that §7.3's
  destination lookup exploits.

---

# Change log

- **2026-09-07**: Initial draft. §0-§16 shipped as one pass;
  Phase 0 crate + same-host round-trip queued as the first
  slice.
