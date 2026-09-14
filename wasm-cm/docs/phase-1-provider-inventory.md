# Phase 1 — Provider-Architecture Inventory + Boundary Spec

Per [ADR-014](decisions/ADR-014-provider-architecture.md) Phase 1.

**Behavior change**: none. This document catalogues existing code
against the new provider taxonomy and formalizes the
`ComponentRuntime` / `CoreRuntime` boundaries.

## 1. Existing artifacts, mapped to the new taxonomy

The workspace already carries most of the required layering. The gap
is largely naming, promotion of a concrete generic to a public trait,
and a redirect for one host that took the anti-pattern path.

### 1.1 CoreRuntime HAL — already exists as `HostEngine`

- **WIT surface**: [`wit/core-engine.wit`](../wit/core-engine.wit)
  (`wasmcm:host/core-engine@0.1.0`). 24 primitives (ADR-002) + 14
  typed load/store helpers = ~38 ops across 6 resource kinds
  (module, instance, function, memory, table, global). ADR-002 pins
  the boundary rules: no CM concepts, no raw pointers, numeric
  callback dispatch (not `funcref` install).
- **Rust surface**: [`crates/wasmcm-host-api/`](../crates/wasmcm-host-api/)
  — hand-written mirror of the WIT interface as `trait HostEngine`
  in `src/engine.rs` (line 134). Consumers program against
  `HostEngine`; adapters implement it.
- **Existing implementations of `HostEngine`**:
  | Impl                                                     | Path                                         | Role                                                                 |
  | -------------------------------------------------------- | -------------------------------------------- | -------------------------------------------------------------------- |
  | `MockEngine`                                             | `adapters/mock/src/engine.rs`                | Test double.                                                         |
  | `WasmtimeCoreEngine`                                     | `adapters/wasmtime-core/src/engine.rs:117`   | Wasmtime-as-Core — ADR-014 `wasmtime-core` provider substrate.       |
  | `WasmtimeCallerEngine<'_,'_>`                            | `adapters/wasmtime-core/src/engine.rs:956`   | Same crate, `Caller`-scoped variant for in-callback use.             |
  | `HostEngineWasm`                                         | `crates/wasmcm-runtime-guest/src/host_engine.rs:231` | Runtime-guest's own HostEngine when *it* runs as a componentized guest. |
  | (JVM impl)                                               | `adapters/endive/…` (Java, not Rust)         | Endive's HostEngine spoken from the JVM adapter — Rust grep misses.  |

- **Missing HostEngine implementations** (Phase 2+ work):
  - WAMR — `hosts/wamr-cm/` currently implements
    `wasmcm:host/core-engine` via wit-bindgen and took the
    wasmtime-shim topology per superseded ADR-013 Blocker-3. Under
    ADR-014 this must be redirected to a native `HostEngine`
    implementation (or a WIT-level equivalent) with **no wasmtime
    dependency**.
  - Chicory — no impl yet.
  - Browser JS — the [`hosts/js-cm/src/core_engine.mjs`](../hosts/js-cm/src/core_engine.mjs)
    landed at `2b2534d` speaks the WIT interface directly; there is
    no separate Rust `HostEngine` for this backend (WIT-level
    equivalence is sufficient).

### 1.2 Portable ComponentRuntime — exists concretely, not yet as a trait

- **The impl**: [`crates/wasmcm-runtime/`](../crates/wasmcm-runtime/)
  is the portable Component Model runtime. Its public entry point is
  `Runtime<E: HostEngine>` (`src/lib.rs`). It is generic over the
  Core HAL, which is exactly the ADR-014 shape at the type level —
  but there is no `trait ComponentRuntime` yet abstracting
  `Runtime<E>` behind a stable consumer-facing interface.
- **Native execution shell** (portable-over-Core-Wasmtime):
  [`hosts/rust/`](../hosts/rust/) — installs
  `wasmos:host/transport@0.1.0` primitives onto a
  `wasmtime::Linker<HostState>` and instantiates
  `wasmcm_runtime_guest.wasm` at the core-Wasm level. This is the
  Rust-side realization of ADR-014's `wasmtime-core` provider path
  (WasmCM's runtime-guest running on top of wasmtime treated as a
  Core engine).
- **`wasmcm:host/component-runtime` WIT proposal**:
  [`docs/component-runtime-interface.md`](component-runtime-interface.md)
  (dated 2026-07-23) already proposes the sibling
  `wasmcm:host/component-runtime@0.1.0` WIT that is the WIT-level
  peer of ADR-014's Rust `ComponentRuntime` trait. Phase 1 formalizes
  the alignment; the two must land together to avoid trait/WIT drift.

### 1.2b Portable ComponentRuntime provider — `hosts/wasmtime-core/` (Phase 3)

- **The impl**: [`hosts/wasmtime-core/`](../hosts/wasmtime-core/) —
  ADR-014 §Two Wasmtime providers' **portable** entry.
  `WasmtimeCoreRuntime` composes `HostedLinker` (raw-core substrate,
  see §1.2 above) with `Runtime<WasmtimeCoreEngine>` and carries the
  `ComponentRuntime` trait impl (`describe()` returns
  `wasmtime-core / Portable / core_runtime = wasmtime`; the four
  operational methods stub with `Unsupported` until the trait bodies
  grow past Phase-3 placeholder shapes, mirroring the Phase-2 impl in
  `crates/wasmcm-runtime/src/provider.rs`).
- **Deliberately no `component-model` feature.** The crate's
  `Cargo.toml` pins `wasmtime = { default-features = false, features
  = ["cranelift", "runtime", "std", "gc", "gc-drc"] }`. Enabling
  `component-model` here would put WasmCM's runtime-guest back inside
  a native CM boundary — the anti-pattern ADR-014 rejects.
- **Phase-3 headline verification**:
  [`hosts/wasmtime-core/tests/dispatch_export.rs`](../hosts/wasmtime-core/tests/dispatch_export.rs)
  compiles `wasmcm_runtime_guest.wasm`, instantiates it on the
  raw-core substrate, and reaches for `wasmcm_dispatch_host_func`
  via ordinary `wasmtime::Instance::get_export` /
  `get_typed_func<(u64, u32, u32, u32, u32, u32), u32>`. Test passes —
  empirical demonstration that closes wasmtime #13976 (the
  `get_core_export` ask can be withdrawn).

### 1.3 Native ComponentRuntime — exists as `hosts/rust-cm/`

- **The impl**: [`hosts/rust-cm/`](../hosts/rust-cm/) — thin
  wit-bindgen wrapper over `wasmtime::component::*`. Per
  [ADR-011](decisions/ADR-011-native-cm-passthrough.md) this is the
  *production* Rust embedder (native-CM pass-through against
  `wasmos:host/embedder@0.1.0`). Under ADR-014 it is a **low-level
  linker-installer utility**: it installs the
  `wasmcm:host/core-engine` WIT interface onto a
  `wasmtime::component::Linker` but does not itself own an `Engine`,
  `Store`, or `Component`. That object-owning wrapper is the new
  §1.3b `hosts/wasmtime-native/` crate (Phase 4). `hosts/rust-cm/`
  stays as-is; the new crate composes over it.

### 1.3b Native ComponentRuntime provider — `hosts/wasmtime-native/` (Phase 4)

- **The impl**: [`hosts/wasmtime-native/`](../hosts/wasmtime-native/) —
  ADR-014 §Two Wasmtime providers' **native** entry.
  `WasmtimeNativeComponentRuntime` owns four wasmtime surfaces:
  `Engine` (component-model feature ON), `Store<HostState>` (behind
  `Arc<Mutex<_>>` for the `&self` compile signature), `Linker<HostState>`,
  and separate storage for compiled `Component`s (behind `Mutex<Vec<_>>`)
  and instantiated `Instance`s. Handles are opaque
  (`WasmtimeNativeComponentHandle` / `WasmtimeNativeInstanceHandle`)
  per the `ComponentRuntime` boundary rules.
- **`component-model` feature deliberately ON.** The crate's
  `Cargo.toml` pins `wasmtime = { ..., features = ["cranelift",
  "runtime", "std", "gc", "gc-drc", "component-model"] }`. Disabling
  `component-model` here would defeat the whole point of the native
  path — the mirror of the ADR-014 §Two Wasmtime providers'
  contrasting `hosts/wasmtime-core` stance.
- **Real bodies at Phase 4**: `describe()` returns
  `wasmtime-native / Native / core_runtime = None`; `compile` runs
  the real `Component::from_binary(&engine, bytes)`; `instantiate`
  runs the real `Linker::instantiate` against the owned `Store` with
  the Phase-1 empty `ImportBag`. `get_export` / `call` remain stubbed
  with `Unsupported` in step with the Phase-2 impl in
  `crates/wasmcm-runtime/src/provider.rs` and Phase-3 stubs in
  `hosts/wasmtime-core/src/lib.rs`; the diagnostic points at
  `hosts/rust-cm`'s typed-func accessors
  (`ce::Host::instance_export_func` / `ce::Host::call`) as the
  interim path until `wasmcm_runtime_api::ComponentValue` leaves
  its Phase-1 placeholder shape.
- **Composition over `hosts/rust-cm`**. `linker_mut()` is the
  documented escape hatch: callers that want the wit-bindgen
  `wasmcm:host/core-engine` interface installed on the same linker
  call `wasmcm_cm_host::add_to_linker(rt.linker_mut())`. This is how
  §1.3's low-level installer and §1.3b's object-owning wrapper
  compose without collapsing into one crate.
- **Phase-4 headline verification**:
  [`hosts/wasmtime-native/tests/native_boot.rs`](../hosts/wasmtime-native/tests/native_boot.rs)
  boots the checked-in `tests/fixtures/01-scalar/component.wasm`
  (add: u32 u32 -> u32, imports-free) through the trait surface:
  provider construction, `describe()` equality with the expected
  `ProviderInfo`, real `compile`, and real `instantiate` all pass.

### 1.4 Adapter-wasm-cm — the portable middle layer

- Lives in `wasmos/adapters/adapter-wasm-cm/` (external to this
  repo). Under ADR-004 it owns `wasmos:runtime/component-model`
  semantics and imports `wasmcm:host/component-runtime` (§1.2
  proposal), composing uniformly against any host that exposes a
  `ComponentRuntime` — native or portable. This is where the "one
  public abstraction" principle from ADR-014 §16 is realized at the
  WIT wire.

## 2. Layer diagram, as of today

```
                              Application / adapter-wasm-cm
                                          |
                        wasmcm:host/component-runtime  (WIT, docs/component-runtime-interface.md)
                        trait ComponentRuntime          (Rust, NOT YET INTRODUCED)
                                          |
                +-------------------------+-------------------------+
                |                                                   |
                v                                                   v
       ComponentRuntime::Native                             ComponentRuntime::Portable
       hosts/rust-cm (Rust)                                 crates/wasmcm-runtime  ← Runtime<E: HostEngine>
       (adapters/wasmtime-native — TBD)                             |
                |                                                   |
                v                                              trait HostEngine  (crates/wasmcm-host-api)
       wasmtime::component::*                                  WIT wasmcm:host/core-engine  (wit/core-engine.wit)
                                                                    |
                                              +---------------------+---------------------+
                                              |                     |                     |
                                              v                     v                     v
                                   WasmtimeCoreEngine        JVM HostEngine        HostEngineWasm
                                   (wasmtime as Core)        (Endive)              (self-hosted componentized)
                                              |
                                              |            + still to build:
                                              |               ChicoryCoreEngine
                                              |               WamrCoreEngine  (redirect from hosts/wamr-cm)
                                              |               JS host — already covered at the WIT layer
                                              v
                                   wasmtime::Module / Linker / Instance / Func / Memory
```

## 3. Boundary spec

Two interfaces. They **MUST NOT** be merged.

### 3.1 `ComponentRuntime` — consumer-facing

Public trait (to be introduced in Phase 1's minimal-boundary PR).
Sits above the provider taxonomy. Every consumer (application code,
`adapter-wasm-cm`) programs against this trait; no consumer speaks
`HostEngine` directly.

Sketch (final surface derived from `docs/component-runtime-interface.md`
+ `hosts/rust-cm/`'s existing methods + `Runtime<E>`'s public API —
Phase-1 output is the trait definition, not a re-implementation):

```rust
pub trait ComponentRuntime {
    type ComponentHandle;
    type InstanceHandle;
    type FuncHandle;
    type Error;

    fn compile(&self, bytes: &[u8]) -> Result<Self::ComponentHandle, Self::Error>;
    fn instantiate(
        &mut self,
        component: &Self::ComponentHandle,
        imports: &ImportBag,
    ) -> Result<Self::InstanceHandle, Self::Error>;
    fn get_export(
        &self,
        instance: &Self::InstanceHandle,
        name: &str,
    ) -> Result<Self::FuncHandle, Self::Error>;
    fn call(
        &mut self,
        f: &Self::FuncHandle,
        args: &[Value],
    ) -> Result<Vec<Value>, Self::Error>;
    // + resources, lifecycles, canonical-ABI wire ops per §Component
    //   Runtime WIT proposal.
}
```

- **No Core-Wasm primitives.** No memory-read/write, no
  `define_host_func`, no direct module compile — those live on
  `HostEngine`.
- **No engine-specific types.** All handles are opaque associated
  types.
- **Providers observable.** Each impl exposes a stable `PROVIDER_ID`
  constant and a `describe() -> ProviderInfo` method (see §5).

### 3.2 `HostEngine` — Core Runtime HAL

Already exists in [`crates/wasmcm-host-api/`](../crates/wasmcm-host-api/).
Locked by ADR-002 boundary rules. Do not extend it with CM concepts.
Extensions to satisfy new CoreRuntime backends should be justified
against ADR-014's Non-goal on the standards question — if an op
can't be implemented portably, that's a finding, not a reason to
grow the trait.

## 4. Phase-1 concrete outputs (no behavior change)

- [x] **ADR-014 landed** (this commit's parent).
- [x] **This document** — provider inventory + boundary spec.
- [ ] **Introduce `trait ComponentRuntime`** in a new
  `crates/wasmcm-runtime-api/` crate (mirrors the
  `crates/wasmcm-host-api/` split). No callers migrate yet — the
  trait is added; `Runtime<E>` and `hosts/rust-cm` implement it in
  Phase 2 without behavior change.
- [ ] **Mark `hosts/wamr-cm/` deprecated** with a clear pointer to
  the redirect that Phase 2 will land. Do not delete —
  `dispatcher.rs` (256-slot pool) and the parts of `ffi.rs` that map
  to raw WAMR primitives are salvageable for the new `HostEngine`
  impl.
- [ ] **Rename docs** — `docs/component-runtime-interface.md` grows a
  status header noting it is now the WIT-level companion to
  ADR-014's `ComponentRuntime` trait, not a standalone proposal.
- [x] **WasmtimeCoreRuntime landed (Phase 3)** — new crate
  [`hosts/wasmtime-core/`](../hosts/wasmtime-core/) composes
  `HostedLinker` + `Runtime<WasmtimeCoreEngine>` under a single
  `ComponentRuntime` impl. `describe()` reports
  `name="wasmtime-core", kind=Portable, core_runtime=Some("wasmtime")`;
  the four operational methods remain stubbed with `Unsupported` in
  step with the Phase-2 impl on `Runtime<E>` (`crates/wasmcm-runtime/
  src/provider.rs`) — real bodies land alongside the
  `ComponentValue` / `ImportBag` growth pass. Ships with the Phase-3
  headline test
  [`tests/dispatch_export.rs`](../hosts/wasmtime-core/tests/dispatch_export.rs)
  proving `wasmcm_dispatch_host_func` is reachable as an ordinary
  Core export via vanilla `wasmtime::Instance::get_export` — closes
  the empirical case for withdrawing wasmtime #13976. Cross-refs the
  new §1.2b entry above.
- [x] **Native provider wraps Engine+Store+Component and implements
  ComponentRuntime (Phase 4)** — new crate
  [`hosts/wasmtime-native/`](../hosts/wasmtime-native/) owns
  `wasmtime::Engine` (component-model ON), `Store<HostState>`,
  `Linker<HostState>`, and separate storage for compiled `Component`s
  and instantiated `Instance`s. `describe()` reports
  `name="wasmtime-native", kind=Native, core_runtime=None`; `compile`
  and `instantiate` are **real bodies** (`Component::from_binary` and
  `Linker::instantiate` respectively — the flagship native-path
  capability); `get_export` / `call` remain stubbed with `Unsupported`
  in step with Phase-2 / Phase-3 shape, pointing callers at
  `hosts/rust-cm`'s typed-func accessors as the interim path. Ships
  with the Phase-4 headline test
  [`tests/native_boot.rs`](../hosts/wasmtime-native/tests/native_boot.rs)
  end-to-end-instantiating `tests/fixtures/01-scalar/component.wasm`
  through the trait surface. Cross-refs the new §1.3b entry above.

## 5. Provider descriptor

Every `ComponentRuntime` impl carries a stable descriptor so
introspection (§ADR-014 §9) can report:

```rust
pub struct ProviderInfo {
    pub name: &'static str,              // "wasmtime-native", "wasmcm-portable"
    pub kind: ProviderKind,              // Native | Portable
    pub core_runtime: Option<&'static str>, // "wasmtime", "wamr", "chicory" — Some only for Portable
    pub wit_version: (u16, u16, u16),
}
```

Feeds directly into the WasmOS service graph output described in
ADR-014 §10.

### 5.5 Provider selection layer (Phase 5)

- **The crate**: [`crates/wasmcm-selector/`](../crates/wasmcm-selector/) —
  ADR-014 §9 `native | portable | auto` selection over the set of
  feature-gated providers. Two Cargo features today:
  - `wasmtime-core` — wires [`SelectionResult::WasmtimeCore`] to the
    Phase-3 [`WasmtimeCoreRuntime`](../hosts/wasmtime-core/src/lib.rs).
  - `wasmtime-native` — wires [`SelectionResult::WasmtimeNative`] to
    the Phase-4 [`WasmtimeNativeComponentRuntime`](../hosts/wasmtime-native/src/lib.rs).
- **Selection API** (see `src/lib.rs`):
  - `SelectionMode { Native, Portable, Auto }`
  - `SelectionConfig { mode, prefer: Option<&'static str> }`
    (builder helper `with_preference(name)`).
  - `SelectionResult` — enum, one variant per feature-gated provider,
    with `describe()` / `kind()` / `name()` delegating to the wrapped
    `ComponentRuntime` impl for uniform introspection.
  - `select(config) -> Result<SelectionResult, SelectionError>` with a
    diagnostic error taxonomy (`NoProviderRegistered`,
    `NoProviderForMode { available }`, `PreferredProviderMissing
    { requested, available }`).
  - `registered_providers() -> Vec<ProviderInfo>` for `--list-providers`
    style tooling.
- **Auto ordering**. Registry lists Native providers first; `Auto`
  picks the first Native match, falling back to the first Portable
  match. With both features enabled, `Auto` picks `wasmtime-native`;
  with only `wasmtime-core`, it falls back cleanly.
- **Design choice — enum, not `Box<dyn>`**. `ComponentRuntime` carries
  four associated types (`ComponentHandle`, `InstanceHandle`,
  `FuncHandle`, `Error`) which are not object-safe by default. The
  finite provider set from ADR-014 §Two Wasmtime providers makes an
  enum the direct match; a later phase can add an `AnyComponentRuntime`
  wrapper trait with type-erased handles and a `select_boxed()` entry
  point when a downstream demands full trait-object dispatch.
- **Verified matrix (Phase 5 landing)**:
  - `cargo build -p wasmcm-selector --release` — default features, no
    providers, `select()` returns `NoProviderRegistered`.
  - `cargo build -p wasmcm-selector --release --features wasmtime-core`
    — Portable path wired.
  - `cargo build -p wasmcm-selector --release --features
    "wasmtime-core wasmtime-native"` — Native + Portable both wired;
    `select(Auto)` returns Native.
  - `cargo test -p wasmcm-selector --features wasmtime-core` and
    `cargo test -p wasmcm-selector --features "wasmtime-core
    wasmtime-native"` — full test matrix passes.
  - `cargo build --workspace --release` — clean.

### 5.6 Differential test harness (Phase 6)

The [`tests/differential/`](../tests/differential/) workspace member
now carries a provider-differential harness alongside its existing
parse/validate + M3 execution parity checks. The Phase-6 harness
runs the same component fixture through every enabled
`ComponentRuntime` provider and emits a deterministic
`DifferentialReport` labelling each provider's outcome at every
stage of the trait pipeline (compile → instantiate → get_export →
call).

Key files:

- [`tests/differential/src/harness.rs`](../tests/differential/src/harness.rs)
  — the runner, `Fixture` shape, `ProviderDriver` object-safe
  adapter, and `DifferentialReport` renderer.
- [`tests/differential/tests/e2e.rs`](../tests/differential/tests/e2e.rs)
  — the integration test that assembles the enabled provider set,
  drives the checked-in fixtures under
  [`tests/differential/fixtures/`](../tests/differential/fixtures/),
  and asserts on `describe()` shape + provider distinguishability +
  divergence classification.

Providers are enabled by feature flag:

- `wasmtime-core` — the Phase-3 Portable-CM provider
  (`hosts/wasmtime-core`).
- `wasmtime-native` — the Phase-4 Native-CM provider
  (`hosts/wasmtime-native`).
- `mock` — `Runtime<MockEngine>` via
  [`adapters/mock`](../adapters/mock/).
- `wamr` — reserved for the ADR-014 redirect of `hosts/wamr-cm/`
  (still gated on the cmake-compat blocker in §1.2).

Because `compile` / `instantiate` / `get_export` / `call` are still
Phase-2/-3 stubs on the portable providers, the harness treats
`StageOutcome::Stub` vs `StageOutcome::Ok` as a pre-declared
"expected" divergence for the checked-in fixtures. The strict
"compile+instantiate must succeed on every provider" assertion is
present as an `#[ignore]`d test that flips green when the trait
bodies grow past their Phase-1 placeholder shapes
(`ComponentValue` / `ImportBag`).

### 5.7 WasmOS integration (Phase 8)

The [ADR-014 §10 WasmOS Integration] surface lives in the sibling
[`~/git/wasmos/`](https://github.com/tegmentum/wasmos) workspace,
composed on top of the Phase-5 selector without a wasm-cm-side code
change (Phase 8 is a wasmos-side wiring exercise, not a new WasmCM
provider). Key entry points:

- **[`crates/wasmos-cm-selector/`](../../../wasmos/crates/wasmos-cm-selector/)** —
  new crate. Bridges `wasmos-machine`'s FeatureCreature-produced
  [`BootstrapCapabilities`](../../../wasmos/crates/wasmos-machine/src/lib.rs)
  to `wasmcm-selector`. Public surface:
  - `select_from_capabilities(&BootstrapCapabilities) ->
    SelectionConfig` — maps
    `has_native_component_model() == true` to `SelectionMode::Auto`
    and `== false` to `SelectionMode::Portable`.
  - `select_from_machine(&MachineGraph, Option<SelectionMode>) ->
    Result<SelectionResult, SelectionError>` — the default the
    Phase-8 hook uses; operators can pass `Some(mode)` to force.
  - `run_bootstrap_with_cm(cfg, probe, label, providers, mode) ->
    Result<BootstrapWithCm, InitError>` — wraps
    `wasmos_init::run_bootstrap` and, if the resolver bound
    `component-model`, calls `wasmcm_selector::select`. Failures
    surface as `InitState::Instantiating` /
    `InitErrorCause::ProviderInstantiationFailure` so the
    wasmos-init state machine's error taxonomy stays uniform.
  - `render_component_model_selection(Option<&ProviderInfo>) ->
    String` — the ADR-014 §10 text form.
  - Re-exports `SelectionMode` / `SelectionConfig` /
    `SelectionResult` / `SelectionError` from `wasmcm-selector` and
    `ProviderInfo` / `ProviderKind` from `wasmcm-runtime-api` so
    downstream consumers pull the whole surface from one crate.
- **[`crates/wasmos-inspect/`](../../../wasmos/crates/wasmos-inspect/)** —
  extension. New `WitComponentModelSelection` mirror of
  `ProviderInfo`, a `with_component_model_selection` builder and
  `component_model_selection()` getter on the `Inspect` struct, and
  a `render::render_component_model_selection` helper that emits
  the same text form as `wasmos-cm-selector`'s standalone helper.
  Depends on `wasmcm-runtime-api` unconditionally (`no_std`, no
  wasmtime pull-through).
- **Cargo features on `wasmos-cm-selector`** — strict forwards to
  the selector's own features. `wasmtime-core` and `wasmtime-native`
  are the two available today; `default = []` per ADR-014 §16
  ("provider choice remains observable" applies at build time too).
- **Verified matrix (Phase 8 landing)**:
  - `cargo build -p wasmos-cm-selector --release` (default) — clean.
  - `cargo build -p wasmos-cm-selector --release --features
    wasmtime-core` — Portable path wired.
  - `cargo build -p wasmos-cm-selector --release --features
    wasmtime-native` — Native path wired.
  - `cargo test -p wasmos-cm-selector` under each combination:
    7 unit tests + 2–4 e2e tests (per feature combination) pass.
  - `cargo build --workspace --release` in wasmos — clean.
  - `cargo build --workspace --release` in wasm-cm — clean
    (doc-only updates on this side).

**Post-Phase-8 follow-up (2026-07-28) — fields promoted onto
`BootResult`.** The single-entry-point tidy-up landed on `wasmos main`:
`wasmos-init` grew a `cm-selector` Cargo feature (plus
`wasmtime-core` / `wasmtime-native` forwards) that wires the selector
directly into `run_bootstrap`'s INSTANTIATING slot and publishes the
result on `BootResult.cm_selection` (`Option<SelectionResult>`) and
`BootResult.cm_info` (`Option<ProviderInfo>`). New callers should
prefer this single entry point over the Phase-8 `run_bootstrap_with_cm`
wrapper; the wrapper and its `BootstrapWithCm` return type remain in
`wasmos-cm-selector` as `#[deprecated]` compatibility shims for one
release cycle. `wasmos-inspect`'s Phase-8 introspection is unchanged —
it consumes the same `CmProviderInfo` mirror, now fed from
`BootResult.cm_info`. Default builds (feature off) still satisfy the
`wasmos-init` Phase-1 invariant "MUST NOT depend on the Component
Model" — the fields are compile-time absent and no wasm-cm dep is
pulled.

**Phase-9 handoff wired (2026-07-28) — `HandoffContext` carries the
CM `ProviderInfo`.** The Phase-9 control-plane handoff now closes the
HANDOFF slot in `wasmos-init::run_bootstrap` behind a new opt-in
`handoff` Cargo feature (orthogonal to `cm-selector`). When both
features are on, the Phase-8 `CmProviderInfo` is projected into
`wasmos_handoff::CmProviderSummary` (a wasm-cm-independent shape —
`wasmos-handoff` never links wasm-cm) and attached to
`HandoffContext.cm_provider` so the control-plane orchestrator can
verify the running CM provider matches its expectations. Callers who
want a real orchestrator instead of the default `StubOrchestrator` use
the additive `wasmos_init::run_bootstrap_with_orchestrator` entry;
`run_bootstrap`'s Phase-8 signature is unchanged. `HandoffError` from
`perform_handoff` aborts the state machine with `InitError { phase =
Handoff, cause = HandoffFailure, .. }` — successful handoffs publish
`BootResult.handoff_report` carrying the orchestrator name and (when
`cm-selector` is on) the CM summary. See
`~/git/wasmos/crates/wasmos-handoff/src/lib.rs` +
`crates/wasmos-init/src/lib.rs::run_handoff_slot` for the wiring.

[ADR-014 §10 WasmOS Integration]: decisions/ADR-014-provider-architecture.md

## 6. Work items unblocked by Phase 1

Phase 2+ can proceed against a stable inventory:

- **Phase 2** — `impl ComponentRuntime` on `Runtime<E>` and on
  `hosts/rust-cm`'s wit-bindgen wrapper. No new logic; just wire the
  trait through.
- **Phase 3** — redirect `hosts/wamr-cm/` to a native `WamrCoreEngine`
  (or `hosts/wamr-core/`) implementing `HostEngine` without a
  wasmtime dependency. Salvage the dispatcher pool from `b5d2a19`.
- **Phase 4** — the `wasmtime-native` provider becomes the natural
  name for `hosts/rust-cm`; add its `PROVIDER_ID` constant and
  `describe()` impl. No new code path.
- **Phase 5–8** — as ADR-014 lays out.

## 7. Non-goals for Phase 1

- No trait migrations of existing callers.
- No renames of existing crates or hosts.
- No WIT-surface changes.
- No provider-selection layer yet.
- No `hosts/wamr-cm/` deletion — deprecation only, redirect lands
  in Phase 3.

Phase-1 output ships as three atomic commits: ADR-014 (done), this
document (this commit), and the new `crates/wasmcm-runtime-api/`
trait skeleton (next commit).
