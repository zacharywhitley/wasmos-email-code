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
  `wasmos:host/embedder@0.1.0`). Under ADR-014 it maps 1:1 to the
  `wasmtime-native` ComponentRuntime provider.
- No changes required except: (a) implement the
  `ComponentRuntime` trait once introduced, (b) surface itself in
  provider selection under the `wasmtime-native` name.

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
