# ADR-0019 — WasmOS as a Nanos unikernel application

- **Status:** Accepted (architecture; Phase N1 authorized, N2-N5 sequenced)
- **Date:** 2026-08-03
- **Supersedes:** —
- **Superseded by:** —

> **Post-Phase-N3 crate-name note (2026-08-05).** Phase N1 shipped the
> node bin under the crate name `wasmos-nanos-node` (see the phase
> descriptions and mapping table below, which are preserved as
> ratified). The bin's job — drive the delivery layer, host wasmtime,
> emit a JSON boot summary — is target-agnostic; only the `nanos-tpm`
> feature is Nanos-specific. As the F container arc opened up
> additional deployment targets for the same bin, the crate was
> renamed `wasmos-node` (bin: `wasmos-node`, lib: `wasmos_node`,
> directory: `crates/wasmos-node/`). Nanos remains one deployment
> target among several under the same bin. The Nanos-specific
> supporting crate `wasmos-platform-nanos` and directories
> `deploy/nanos/` / `tests/nanos-boot-integration/` keep their names —
> they're genuinely Nanos-scoped. The `just` recipes were renamed to
> match: `build-node`, `build-node-x86_64-linux`,
> `build-node-x86_64-musl`, `dev-node-nanos` (the Nanos-specific
> QEMU-launch recipe keeps the `nanos` qualifier).
- **Depends on:** [ADR-0004 portable adapter owns capability semantics](0004-portable-adapter-owns-capability-semantics.md),
  [ADR-0006 wasmos-init bootstrap](0006-wasmos-init-bootstrap.md),
  [ADR-0009 zerofs-wasm backing](0009-zerofs-wasm-as-fs-backing.md),
  [ADR-0011 capability-authority procedures](0011-capability-authority-procedures.md),
  [ADR-0012 capability naming grammar](0012-capability-naming-grammar.md),
  [ADR-0017 wasmos delivery layer](0017-wasmos-delivery.md)
- **Related docs (this repo):**
  `docs/design/wasmos-init.md`, `docs/design/wasmos-delivery.md`,
  `docs/design/nanos-tpm-crb-transport.md` (companion to this ADR — the
  Nanos-side kernel driver + syscall ABI),
  `crates/wasmos-runtime-provider/src/lib.rs` (the Phase 11 seam this
  ADR extends),
  `crates/wasmos-security/src/lib.rs` (the Phase 7 provider catalogue
  this ADR extends),
  `crates/wasmos-init/src/lib.rs` (the core-Wasm entry the Nanos ELF
  hosts),
  `crates/wasmos-delivery-boot/src/main.rs` (the native provision-mode
  boot CLI whose flow the Nanos ELF re-uses)
- **Related repos:**
  `nanos` (upstream unikernel — needs an out-of-tree fork for the CRB
  driver until the change lands upstream),
  `ops` (Nanos disk-image builder — may need a companion patch for
  TPM configuration; scoped separately),
  `citadel` (existing hardware-trust crate that already implements the
  `citadel-tpm2` / `citadel-vtpm` / `citadel-mock-tpm` provider rows
  referenced by `wasmos-security`),
  `wasm-cm` (the WasmCM runtime-guest, already vendored to
  `dist/adapter-wasm-cm.component.wasm`)
- **Related memory:** —

## Context

An external design proposal ("WasmOS on Nanos Unikernel Design",
2026-08-03) specifies WasmOS as the sole application running on the
Nanos unikernel, with TPM 2.0 CRB support and a swtpm-backed
development environment. The proposal covers valuable ground —
Nanos as a deployment target, a CRB-based TPM transport,
graph-root attestation semantics, an "honesty label" for measurement
provenance — but structurally re-invents several subsystems that are
already accepted and shipped in this tree:

- A `Platform` trait that duplicates `wasmos-runtime-provider`'s
  `RuntimeProvider` (Phase 11 of ADR-0006).
- A boot sequence that renames ADR-0006's 11 phases.
- A `wasmos-tpm` crate + `wasmos:security/tpm` WIT + `tpm.*`
  capability vocabulary that parallels `wasmos-security` +
  `crypto.*` (Phase 7 of ADR-0006, already implemented).
- An "Artifact resolver / Component loader" that parallels the
  delivery layer (ADR-0017, D1-D5, all landed under
  `crates/wasmos-artifact-{cache,cache-http,resolver}` +
  `crates/wasmos-manifest-codec` + `crates/wasmos-snapshot-cache` +
  `crates/wasmos-delivery-boot`).
- A `WasmRuntime` trait that duplicates `RuntimeProvider`'s
  adopt-vs-provision split (ADR-0006 §4).

The proposal's genuinely-new work is:

1. Making Nanos a first-class **provision-mode** target under the
   existing `RuntimeProvider` shape.
2. A **TPM 2.0 CRB transport** at the Nanos kernel level (no
   existing wasmos code has a Nanos-side TPM transport).
3. Composing **graph-root attestation** with the delivery layer's
   manifest signature — the two chains currently exist independently
   and must reconcile at the verifier.

This ADR accepts those three additions and rejects the parallel-
architecture parts of the external proposal. The kernel-driver
work — the largest single new piece — is scoped separately in
`docs/design/nanos-tpm-crb-transport.md`.

## Decision

**Adopt WasmOS-as-Nanos-application as a new provision-mode
target under `wasmos-runtime-provider` (ADR-0006 Phase 11), a new
Nanos-CRB variant of `wasmos-security`'s `citadel-tpm2` provider
row (ADR-0006 §17), and a new attestation-binding between the
node's TPM identity and the delivery-layer's manifest trust root
(ADR-0017 §10).**

The Nanos ELF that Nanos loads is a small `wasmos-nanos-node`
crate whose main() reuses `wasmos-delivery-boot`'s pipeline against
a Nanos platform adapter. `wasmos-init.wasm` (the ADR-0006 core
module, produced by `just wasmos-init`) is fetched by digest through
the delivery layer, streaming-compiled into the embedded engine,
and invoked exactly as `crates/wasmos-delivery-boot` already does
for native provision-mode boot.

Core invariants:

1. **No parallel architecture.** Every ADR-0006 phase, ADR-0017
   delivery step, ADR-0011 capability enforcement, and ADR-0004
   adapter contract applies unchanged. Nanos is a *substrate*, not
   a *replacement*.
2. **TPM policy stays in `wasmos-security`.** The Nanos CRB
   transport is the fifth `SecurityProbe` implementation (alongside
   the four `citadel-*` / `fc-*` rows). Guests see `crypto.random`
   / `crypto.sign` / `crypto.attestation` — never `tpm.random`.
3. **The delivery layer runs on Nanos unchanged.** Manifest fetch,
   Ed25519 verify, artifact resolve, snapshot cache — all of it
   composes with a Nanos block device and network stack.
4. **The Nanos kernel exposes transport, not policy.** No key
   hierarchy, no PCR allocation, no attestation-verifier trust
   store in the kernel. Every semantic decision lives in a wasmos-
   * crate.

### Existing tree → external-design mapping

The external design's subsystems map onto substantial infrastructure
that already exists. This ADR pins the mapping so implementation
reuses rather than replaces.

| External design concept                       | Existing home                                                       | Reuse mode                                                                                        |
|-----------------------------------------------|---------------------------------------------------------------------|---------------------------------------------------------------------------------------------------|
| `wasmos-node` ELF                             | New tiny `crates/wasmos-nanos-node/` bin                            | Wraps `wasmos-delivery-boot`'s pipeline; adds Nanos entry point + platform adapter.               |
| `Platform` trait (§8.2)                       | `wasmos-runtime-provider::RuntimeProvider` (ADR-0006 Phase 11)      | Extend with `NanosRuntimeProvider`; no new trait.                                                 |
| Boot sequence (§9)                            | ADR-0006 phases 1-11 + `wasmos-init`                                | Nanos-specific bindings of existing phases; `wasmos-bootstrap-log::BootstrapLog` is the record.   |
| `WasmRuntime` trait (§11.1)                   | `wasmos-runtime-provider::RuntimeProvider` + adapter-* crates       | The provision-mode Wasmtime path already exists; WAMR shipping is separate work.                  |
| `wasmos-tpm` crate + `tpm.*` caps (§18-§19)   | `wasmos-security` + `crypto.*` capability vocabulary (ADR-0006 §17) | New Nanos-CRB variant of the `citadel-tpm2` provider row; no new WIT interface.                   |
| Artifact resolver / verifier / loader (§10.1) | `crates/wasmos-{artifact-cache,manifest-codec,artifact-resolver}`   | Nanos ELF calls the same delivery-layer stack as `wasmos-delivery-boot`.                          |
| Component-model bootstrap (§10.1 "wasmcm")    | `crates/wasmos-cm-selector` + `crates/adapter-wasm-cm`              | Runs via `wasmos-init`'s `cm-selector` feature (ADR-0006 §8, Phase 8).                            |
| Node identity + attestation (§20-§22)         | `crypto.attestation` capability in `wasmos-security`                | New `NodeIdentityService` reads from `crypto.attestation`; binds to manifest trust root — §Rationale below.    |
| Storage layout (§12)                          | ADR-0009 (zerofs) + DuckLink/SQLink for structured state            | Nanos block device backs `dist/`-style CAS + ADR-0009 zerofs-wasm; no new StorageClass enum.      |
| TPM CRB transport (§13-§17)                   | Nothing (genuinely new)                                             | Kernel driver + syscall in Nanos fork; scoped separately in `docs/design/nanos-tpm-crb-transport.md`. |
| swtpm dev environment (§23)                   | Nothing (genuinely new)                                             | New `deploy/nanos/` scripts; QEMU launcher; `just dev-nanos-node` recipe.                         |
| Graph-root attestation (§22.3)                | Manifest digest already exists (ADR-0017 §10)                       | New `AttestationGraphRoot` composes wasmos-init digest + manifest signature kid + closure digests. |

**Nothing on this list gets rewritten by this ADR.** The Nanos
target is the fourth `RuntimeProvider` variant (after Wasmtime,
WAMR, adopt-mode JS). The TPM CRB transport is the fifth
`SecurityProbe` backend (after `/dev/tpmrm0`, vTPM component, mock,
PKCS#11). Both slot into shapes ADR-0006 already fixed.

## Phased implementation

Five phases, each additive on the previous. `N` prefix distinguishes
from ADR-0006's numeric-only phases.

- **Phase N1 — Nanos target for `wasmos-runtime-provider`.**
    - New `crates/wasmos-nanos-node/` (Rust bin, `[[bin]]` named
      `wasmos-nanos-node`) that composes into a Nanos-loadable
      ELF.
    - Reuses `wasmos-delivery-boot::run`'s pipeline with a Nanos-
      flavored `RuntimeProvider` selecting the embedded engine.
    - `ops` disk-image build recipe under `deploy/nanos/ops/`.
    - Exit criteria: image boots under QEMU, resolves + instantiates
      a manifest-declared workload end-to-end. No TPM required.

- **Phase N2 — Nanos CRB transport (external repo work).**
    - Full scope in `docs/design/nanos-tpm-crb-transport.md`.
    - Deliverable: a Nanos fork with a CRB kernel driver and an
      application-facing syscall (`nanos_tpm_command`), plus swtpm-
      backed dev environment and unit + integration tests.
    - No wasmos-* changes required — this phase produces a Nanos
      kernel and a raw transport syscall.

- **Phase N3 — `wasmos-security` Nanos-CRB provider row.**
    - New provider in the `wasmos-security` catalogue:
      `citadel-tpm2-nanos-crb` — same trust properties as
      `citadel-tpm2` (Hardware-backed / non-extractable / attestable
      / persistent), transport via the Phase N2 syscall.
    - `SecurityProbe` implementation lives in
      `crates/wasmos-platform-nanos/` (new, tiny — probe + syscall
      wrapper).
    - Guests continue to import `crypto.random`, `crypto.sign`,
      `crypto.attestation`; the resolver picks the Nanos-CRB row
      when the machine graph reports Nanos.
    - Exit criteria: `just dev-nanos-node --with-tpm` produces
      randoms + signatures from a swtpm-backed CRB device via
      the standard `crypto.*` capabilities. No `tpm.*` capabilities
      are added.
    - **F5-parity closure (Task-#21 sibling).** The
      `wasmos-platform-nanos` probe already emits
      `Vec<wasmos_capability::Provider>` rows; on the daemon side
      Task #21 (`fed27d5`) added
      `wasmos_runtime::bootstrap::System::register_providers` so
      those rows land in a runtime-owned
      `Arc<Mutex<ProviderRegistry>>` and become queryable via
      `SELECT * FROM "wasmos.providers.discovered"`. wasmos-node
      does not compose a `bootstrap::System` (its pipeline is
      delivery-layer only, and pulling `wasmos-runtime` in would
      balloon the ELF into daemon territory — wasmtime, DuckDB,
      SQLite, reqwest, tokio-full, secure-log, chronos,
      component-manager, scheduler, capability-authority). The
      Nanos closure lives in `crates/wasmos-node/src/providers.rs`:
      a local `Arc<Mutex<wasmos_capability::ProviderRegistry>>`
      (pattern mirror of the daemon field, harmless in the single-
      threaded boot but self-documenting) holds the discovered rows
      and `render_json` emits them under a top-level `providers`
      field — the console-side equivalent of the daemon's SQL
      projection. Gated on `nanos-tpm` and `tpm.present == true`;
      omitted on the no-TPM / feature-off paths. `wasmos-capability`
      is `no_std + alloc` with zero external deps and was already
      transitively pulled in via `wasmos-platform-nanos`, so making
      the wasmos-node -> wasmos-capability arrow direct compiles
      nothing new. `tests/nanos-boot-integration` asserts both the
      populated-rows and field-absent shapes end-to-end.

- **Phase N4 — Attestation-graph-root ↔ manifest signature binding.**
    - New `crates/wasmos-attestation-graph/` composes:
      - Node attestation key (TPM-backed under `crypto.attestation`).
      - Delivery-layer trust root (`kid` that verified the manifest,
        already recorded on `BootResult.verifiedByKid` per
        ADR-0017).
      - `wasmos-init` digest (already in `dist/wasmos-init.config.json`).
      - Resolved digest closure (already returned by
        `wasmos-artifact-resolver`).
      - Wizered post-init memory hash, when present (per
        `WIZER_WASMOS_INIT_EXTENSION_KEY` in
        `wasmos-snapshot-cache`).
    - Emits a `WasmOsEvidence` envelope with an explicit
      `MeasurementAuthority` label — `firmware-measured` /
      `hypervisor-measured` / `wasmos-self-measured` / `unmeasured`
      per the external design's §21.1 (this is a good design point
      worth preserving).
    - Exit criteria: an external verifier can validate that the
      running node (a) has a TPM-attested identity and (b) is
      running the specific manifest signed by a specific `kid`.

- **Phase N5 — End-to-end acceptance.**
    - `just e2e-nanos-node` builds the image, launches swtpm +
      QEMU, provisions node identity, fetches a manifest by
      digest, resolves + instantiates, invokes a service over the
      network, retrieves attestation evidence, verifies
      externally, reboots, confirms persistence, produces a
      machine-readable report.
    - Blocks on N1-N4.

**This ADR authorizes Phase N1 immediately.** N2 depends on the
Nanos-fork decision (§Deferred). N3-N5 sequence after N1 + N2.

## Rationale

**The tree is already 80% of the way there.** wasmos-runtime-provider
covers the RuntimeProvider abstraction. wasmos-security covers the
TPM-as-capability-provider architecture. The delivery layer covers
manifest fetch + verify + resolve + snapshot cache. wasmos-init
covers the bootstrap. wasmos-cm-selector covers CM provider
selection. Nanos is a substrate the existing pieces run on; the
external design got confused by the substrate change and re-invented
architecture that had already been decided.

**Attestation-manifest binding is the load-bearing new work.** The
node's TPM identity proves *what booted*. The delivery layer's
Ed25519-signed manifest proves *what was deployed*. Without a
binding, a verifier learns one or the other but not both — and can
be fooled into believing a compromised deployer's manifest ran on a
trusted node. Phase N4 exists to close that gap.

**The external design's §21.1 honesty label is preserved.** The
`MeasurementAuthority` enum — `firmware-measured` /
`hypervisor-measured` / `wasmos-self-measured` / `unmeasured` — is
the single best design point in the external proposal. This ADR
carries it into `wasmos-attestation-graph` unchanged: attestation
evidence must never lie about where the measurement chain
actually originated.

**No `tpm.*` capability vocabulary.** ADR-0006 §17 was explicit:
"security is expressed as capability providers rather than special
cases." Adding a `tpm.*` namespace re-couples workloads to a
specific backend, which the resolver was built to avoid. Guests
that want an attestation quote import `crypto.attestation`; the
resolver picks `citadel-tpm2-nanos-crb` on Nanos, `citadel-tpm2`
on Linux hosts with `/dev/tpmrm0`, `citadel-vtpm` in a wasm-nested
build, `citadel-mock-tpm` in a test harness — all satisfying the
same request.

**Storage stays out of scope of this ADR.** The external design's
§12 StorageClass enum conflicts with existing DuckLink/SQLink/
zerofs subsystems. Rather than reconcile, this ADR limits itself to
"Nanos block device + delivery-layer CAS in `/dist`-shaped files"
for Phase N1. ADR-0009's zerofs binding continues to work on Nanos
unchanged (it's a `wasi:filesystem` provider). A future ADR takes
the DuckLink/SQLink retrofit if Nanos deployment demands it.

**WAMR-vs-Wasmtime deferred.** The external design's §34
recommendation of WAMR conflicts with the tree state: adapter-
wamr is a stub, adapter-wasmtime is shipping. This ADR does not
pick a first engine; Phase N1 uses whichever adapter is furthest
along at Phase-N1-start-time, and the choice is recorded in the
image manifest. When adapter-wamr matures independently, a Nanos
image built against it becomes an available deployment shape.

## Consequences

**Positive:**

- Delivery-layer stack (ADR-0017) works on Nanos without
  modification. The existing `wasmos-delivery-boot` CLI is
  effectively the reference implementation of the Nanos node's
  main-loop.
- TPM is one more `SecurityProbe` backend, not a new subsystem.
  The wasmos-security architecture (capability providers all the
  way down) demonstrates that TPM was always meant to be pluggable
  per platform.
- Attestation composes: a verifier gets both `what booted`
  (TPM-attested node identity) and `what was deployed` (delivery-
  layer manifest kid) in one evidence envelope.
- Nanos-fork work is scoped separately (companion design doc); this
  ADR can advance without waiting for Nanos upstream.
- No new capability vocabulary, no new WIT interfaces, no new
  boot-phase names — merge conflict surface with the existing tree
  is minimal.

**Negative:**

- Nanos fork is real work and creates a maintenance burden until
  the CRB driver lands upstream. §Deferred names the fork strategy
  as an open decision.
- Adapter-wamr's stub state means the first Nanos image ships
  against Wasmtime, which pulls a larger dep graph than the
  external design assumed. This is offset by Wasmtime being the
  shipping adapter — the risk is honest.
- `wasmos-attestation-graph` is a new crate that has to touch both
  wasmos-security and the delivery-layer. Its extension key in the
  snapshot cache is reserved (`wizer:wasmos-init:v1`) but the
  attestation slot itself is new — Phase N4 must pick a namespaced
  key.
- Ops (the Nanos disk-image builder) may need TPM configuration
  awareness. The external design's §23.3 Phase B proposal is
  scoped separately as an upstream ask.

**Neutral:**

- Existing ADR-0006 phases 1-11, ADR-0017 phases D1-D5,
  ADR-0011 capability enforcement, and ADR-0012 naming grammar
  all apply on Nanos unchanged. This is a decision to *not*
  re-derive any of them for the substrate change.
- The Nanos kernel driver adds an out-of-tree carried-patch until
  upstream lands it; strategy pinned in §Deferred.
- Ops swtpm integration is a nice-to-have that shortens
  development iteration. Phase N1 doesn't require it — a wrapper
  script suffices — but the upstream ask is worth pursuing in
  parallel.

## Missing services the external design didn't call out explicitly

For completeness — the external design's §10.2 defers most current
WasmOS work. This ADR names how they fit in the Nanos target when
they land:

- **Continuity migration.** ADR-referenced `wasm-continuity`
  envelope format (recently fixed for v2 `LogicalState.version`)
  works on any provision-mode target. Node TPM identity is
  explicitly *not* part of the migratable envelope (§26.4 of the
  external design got this right); workload identity travels.
- **DuckLink / SQLink.** Backed by Nanos block storage;
  ADR-0011/0013 capability-authority + scheduler SQL surfaces work
  unchanged.
- **Zenoh / Girder / OpenRaft.** All wire-protocol services;
  they use Nanos's TCP/UDP + optional WireGuard for transport.
  No wasmos-side changes required.
- **ZeroFS (ADR-0009).** Runs as a Component Model guest on the
  embedded engine; the S3 backing consumes Nanos's TLS + HTTP
  stack.
- **FortuneCookie (ADR-0002 admission).** Runs as an admission
  controller component per ADR-0002; the Nanos node's identity may
  be an input to FC policy decisions but the admission mechanism is
  unchanged.

## Deferred

Explicitly out of scope for the initial implementation:

1. **Choice of Nanos fork strategy.** Options: (a) carry patches
   out-of-tree in a `deploy/nanos/patches/` directory + rebuild
   Nanos from source each build, (b) vendor a Nanos snapshot into
   `deploy/nanos/vendored/`, (c) require upstream Nanos to land
   the CRB driver first. Decision belongs in Phase N2.
2. **Choice of first embedded engine.** WAMR vs Wasmtime depends
   on adapter-wamr's maturity at Phase-N1-start-time. Decision
   belongs in Phase N1.
3. **Ops upstream TPM configuration.** Scoped separately as an
   ask to the Ops maintainers. Phase N1 uses a script wrapper.
4. **Physical TPM passthrough.** The external design's §14.1
   correctly identifies this as secondary. Skip until swtpm-backed
   development is stable.
5. **ARM64 support.** Wait for x86-64 to stabilize.
6. **Nanos-specific storage class taxonomy.** Wait for a concrete
   need beyond CAS + zerofs.
7. **Live migration of physical TPM state.** Correctly named as
   non-goal in the external design's §3.

## Open decisions this ADR does not resolve

The external design's §33 lists 12 open decisions. This ADR pins
three of them and defers the rest:

**Pinned:**

- (external Q3) *TPM command library*: use whatever `citadel`
  crate already uses for its Linux `/dev/tpmrm0` provider —
  consistency across `citadel-*` rows is more important than
  per-platform optimization.
- (external Q5) *Independent attestation + node signing keys*:
  yes. Matches ADR-0006 §17's split between `crypto.attestation`
  and `crypto.sign`.
- (external Q12) *FortuneCookie credentials via derived service
  keys*: yes. Node key is not directly exposed; service keys
  derive from it per ADR-0002's admission model.

**Deferred:**

- (external Q1) *Dedicated syscall vs `/dev/tpm0`*: belongs in
  the companion design (`docs/design/nanos-tpm-crb-transport.md`).
- (external Q2) *ACPI vs manifest discovery*: belongs in the
  companion design.
- (external Q4) *PCR allocation profile*: belongs in Phase N4.
- (external Q6, Q7) *WAMR vs Wasmtime, AOT compilation*: belongs
  in Phase N1.
- (external Q8, Q9, Q10, Q11): scoped after N3.
