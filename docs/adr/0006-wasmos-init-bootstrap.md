# ADR-0006 — WasmOS Bootstrap and Initialization (`wasmos-init`)

- Status: **Accepted** (architecture; phased implementation begins now)
- Date: 2026-07-25
- Depends on: [ADR-0001 capability-resolved assembly](0001-capability-resolved-assembly.md),
  [ADR-0002 FC admission integration](0002-fc-admission-integration.md),
  [ADR-0004 portable adapter owns capability semantics](0004-portable-adapter-owns-capability-semantics.md)
- Related: `~/git/feature-creature/`, `~/git/wasm-cm/`, `~/git/citadel/`,
  `~/git/fortunecookie/`, `crates/resolver/`, `crates/adapter-*/`,
  `crates/controller-allow-all/`, `wit/host-bootstrap.wit`,
  `wit/host-caps.wit`, `wit/host-control-plane.wit`

## Context

WasmOS composition has been emergent — libraries initialize each other
by import order and by whatever the host adapter happens to arrange.
The tree already has a resolver, capability adapters, a policy
controller, and bootstrap-shaped WIT contracts, but there is no
explicit boot subsystem naming the sequence, no artifact called
"wasmos-init," and no first-class representation of the machine that
WasmOS actually landed on versus the system it composed.

Complexity is now high enough that this must become an explicit
architectural subsystem. The full design lives in-tree as
`docs/design/wasmos-init.md` (imported from the design document dated
2026-07-25). This ADR names the decision and scopes the phased
rollout.

## Decision

**Adopt the WasmOS Bootstrap and Initialization Architecture as
specified in `docs/design/wasmos-init.md`.** Implementation proceeds
in 11 phases matching §31 of the design document. The central artifact
is `wasmos-init`, a **core WebAssembly module** (not a component) whose
sole public entry is `init(config_ptr, config_len) -> status`.

Core invariants adopted (§34):

1. WasmOS never assumes more about its underlying WebAssembly
   environment than its bootstrap floor guarantees. Everything else
   must be discovered, verified, provisioned, synthesized, or
   rejected explicitly.
2. Every capability in the running WasmOS must have an identifiable
   provider and provenance.
3. WasmOS must be able to explain how the machine it discovered
   became the system it is currently running.

## Existing tree → design mapping

The design's subsystems map onto substantial infrastructure that
already exists. This ADR names those mappings so the phased rollout
reuses rather than replaces.

| Design concept | Existing home | Reuse mode |
|---|---|---|
| FeatureCreature (§7) | `~/git/feature-creature/` | Depend on the existing detector.wasm + core probes. Add a Rust integration shim in `crates/wasmos-machine/`. |
| System resolver (§11) | `crates/resolver/` | Extend to consume the new capability/provider/machine types. |
| Policy controller (§11.3) | `crates/controller-allow-all/` | Reference impl; add a builder API for policy composition. |
| Adapter-as-provider (§9, §10) | `crates/adapter-{wasmtime,wamr,js,wasm-cm}/` | Wrap under the new `Provider` trait; adapters remain the concrete implementations. |
| Component Model provider selection (§19, §20) | wasm-cm's `wasmcm_runtime_guest.wasm` + `hosts/rust-cm` (ADR-011 native-CM pass-through) | WasmCM is the synthesized fallback. Native CM is the pass-through path. Resolver picks. |
| Bootstrap WIT (§6.2) | `wit/host-bootstrap.wit` | Existing WIT gives shape; wasmos-init's ABI is a core-Wasm entry point that eventually exposes bootstrap via WIT after CM is established. |
| Capabilities & grants (§9, §28) | `wit/host-caps.wit`, `wit/host-grants.wit` | The capability vocabulary this ADR references. |
| Control-plane handoff (§21) | `wit/host-control-plane.wit` | Existing WIT is the handoff contract; wasmos-init transfers control to whatever component satisfies it. |
| Trust / audit (§17, §28) | `~/git/citadel/`, `~/git/fortunecookie/` | Security capability providers. Integrated in Phase 7. |
| WASI (mentioned as missing in prompt) | wasi-rs crates + WASI adapters through host-wasmtime WIT | WASI facilities are capabilities like any other. Discovered/provisioned per §9. |

**Nothing on this list gets rewritten by wasmos-init.** wasmos-init is
the orchestration layer that pulls existing pieces together under the
capability-resolution model.

## Phased implementation

Per §31, in this order:

- **Phase 1** — Bootstrap skeleton: `crates/wasmos-init` core Wasm
  module, single `init` entry, config decoding, bootstrap state,
  structured `InitError`.
- **Phase 2** — FeatureCreature integration: embed core probing path,
  produce `BootstrapCapabilities` + `MachineGraph`.
- **Phase 3** — Bootstrap logging: early boot buffer, structured
  boot events.
- **Phase 4** — Capability/provider model: `Capability`,
  `Requirement`, `Provider`, `ProviderProvenance`, `ProviderTrust`
  types. Not coupled to CM availability.
- **Phase 5** — Resolver: extends existing `crates/resolver/` to
  consume the Phase 4 types. First real test: Component Model
  provider selection.
- **Phase 6** — Graph representation: `DesiredGraph`, `MachineGraph`,
  `ResolvedGraph`, `RunningGraph`, with resolution explanations from
  the beginning.
- **Phase 7** — Security provider bootstrap: TPM/PKCS#11 via citadel +
  fortunecookie as capability providers. Audit log once its crypto
  requirements resolve.
- **Phase 8** — WasmCM integration as a normal provider of
  `component-model`. Resolver selects between native runtime CM and
  WasmCM.
- **Phase 9** — Control-plane handoff via `wit/host-control-plane.wit`.
- **Phase 10** — WIT introspection: expose graphs + capabilities +
  providers + explanations through Component Model interfaces.
- **Phase 11** — Provision-mode runtime interface: `RuntimeProvider`
  abstraction; Wasmtime first.

**This ADR authorizes Phases 1-4 immediately.** Phases 5-11 are
sequenced follow-ons.

## Rationale

**The design is right and the tree is 60% of the way there.**
FeatureCreature exists. Resolver exists. Adapters exist as providers
in all-but-name. Bootstrap WIT contracts exist. Trust infrastructure
exists. wasmos-init is the missing orchestration layer that names the
sequence and enforces the invariants.

**Building on wasm-cm's compiler/executor split (ADR-009 in
wasm-cm).** WasmCM as a `component-model` capability provider fits
naturally: the resolver picks it when native CM is unavailable, and
the runtime-guest becomes just one of two possible implementations.
The circular-dependency worry (§20) is resolved by the design's
insistence that wasmos-init be core Wasm and select the CM provider
after it has run.

**Two runtime modes (§4).** Adopt mode (browser, workerd) and
provision mode (Wasmtime) are architecturally distinct and must not
be conflated. The design's `RuntimeProvider` abstraction handles both
categorically. Wasmtime pass-through via ADR-011 becomes the initial
provision-mode implementation.

**Explainability is not an afterthought (§14, §31 Phase 6).**
Resolution explanations must be captured at resolution time, not
recovered after the fact. Every design surface — resolver, graphs,
audit log, introspection API — carries them.

## Consequences

**Positive:**

- Boot becomes deterministic, diagnosable, and portable across every
  target runtime WasmOS supports.
- Existing infrastructure (resolver, adapters, bootstrap WIT, trust)
  keeps its role and gets named formally.
- Component Model provider selection stops being a hard-coded boot
  path — it goes through the resolver like everything else.
- Adopt vs provision modes get named categorically. Browser and
  Wasmtime paths stop being case-specific special-cases.
- WasmCM's compiler/executor architecture (wasm-cm ADR-009) integrates
  as a capability provider, not as a special boot artifact.

**Negative:**

- Substantial new subsystem — Phases 1-4 alone are foundational work
  before user-visible behavior changes.
- The 11-phase rollout takes weeks to months. Intermediate states
  need to be shippable; not everything is available at once.
- Existing callers of `crates/resolver/` will need to migrate to
  Phase 4's `Capability`/`Provider` types. Migration is straightforward
  but touches every adapter.
- FeatureCreature was designed to be independently consumable. Its
  role as a WasmOS bootstrap subsystem must not compromise that.

**Neutral:**

- Existing WIT contracts (`host-bootstrap`, `host-caps`,
  `host-control-plane`, `host-grants`) don't change shape. They gain
  formal roles in the boot sequence.
- The core `wasmos_start` shim in wasm-cm (per wasm-cm ADR-006) stays
  as the JS/Node/browser embedder pattern. WasmOS boot happens after
  `wasmos_start` returns — they're stacked layers.

## Missing services the design didn't call out explicitly

The design says WASI, runtime, and other services may have been left
out. This ADR names them for completeness — each is a capability
handled by §9's provider model:

- **`wasi-preview2`** — filesystem, clocks, random, sockets, io.
  Providers: existing wasi-rs crates (component form) or native host
  bindings (browser fetch, Node fs, Wasmtime WASI ctx).
- **`http-server`** — Cloudflare Workers, WASI-http, hyper via
  Wasmtime.
- **`compose`** — the dynamic-linker composition layer
  (`crates/compose-dynlink-adapter/`).
- **`admission`** — the FeatureCreature-based admission gate
  (ADR-0002 already established).
- **`observability`** — telemetry/metrics; not scoped to Phase 1-4.
- **`memory.tiered`** — tiered virtual memory substrate provider from
  `~/git/tvm-wasm/`. Replaces a single monolithic linear memory with a
  directory of typed regions (heap / arena / blob / page-store),
  policy-driven (pinnable, spillable, initial tier), handle-accessed
  (never raw cross-region pointer). Integrates as a
  `ProviderProvenance::WasmosService` provider satisfying
  `memory.tiered` capability; policy can require it for workloads that
  need >4 GB working set or explicit spill lifecycle. Trust properties:
  `Persistent` for spilled regions, `Ephemeral` for in-core-only.
- **`execution.actors`** — actor-structured multicore Wasm runtime
  from `~/git/girder/`. BEAM-influenced supervisor tree over Wasmtime
  + Tokio. Provides parallelism as many isolated single-threaded
  instances rather than shared-memory threads. Integrates as a
  `ProviderProvenance::WasmosService` provider satisfying
  `execution.actors` capability with sub-capabilities `execution.
  supervision-tree`, `execution.mailbox`, `execution.epoch-preemption`.
  Trust properties: `Ephemeral` (per-instance isolation).

Both tvm-wasm and girder land as normal capability providers via
the same shape Phase 7-8 use for security + component-model providers.
No special-casing; the resolver picks between actor-runtime and
wasi-threads based on policy + machine graph, and between tiered-
memory and monolithic-linear-memory based on workload requirements.

## Deferred (from §33)

Explicitly out of scope for the initial implementation:

- Arbitrary distributed graph resolution.
- Live migration between runtime engines.
- Sophisticated optimization of provider selection.
- Complete dynamic re-resolution.
- Hot replacement of foundational providers.
- General package manager.
- Full boot-rollback semantics.
- Component Model representation of the bootstrap ABI itself
  (wasmos-init stays core-Wasm; introspection over CM happens after
  handoff, per §10).
