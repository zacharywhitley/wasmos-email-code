# ADR-014 — WasmCM Provider Architecture

- Status: **Accepted**
- Date: 2026-07-27
- Depends on: [ADR-002](ADR-002-core-engine-boundary.md),
  [ADR-004](ADR-004-adapter-emission-strategy.md),
  [ADR-011](ADR-011-native-cm-passthrough.md)
- Supersedes: [ADR-013](ADR-013-wamr-core-engine-port-scope.md) Blocker-3
  "wasmtime-shim CM composition inside `hosts/wamr-cm/`". WAMR must run
  the portable CM impl over its own Core Wasm surface, not defer to a
  nested wasmtime instance.
- Related:
  wasmtime issue [#13976](https://github.com/bytecodealliance/wasmtime/issues/13976)
  (the `get_core_export` ask is withdrawn by this ADR),
  [`hosts/rust-cm/`](../../hosts/rust-cm/),
  [`hosts/wamr-cm/`](../../hosts/wamr-cm/),
  [`hosts/js-cm/`](../../hosts/js-cm/).

## Summary

WasmCM is a portable Component Model runtime abstraction with pluggable
providers. It is not itself required to execute as a component.

Providers come in two classes:

1. **Native Component Model providers** — delegate CM operations to an
   underlying runtime that implements the Component Model natively
   (wasmtime).
2. **Portable Core providers** — WasmCM implements CM semantics itself
   using only the underlying engine's Core Wasm facilities (WAMR,
   Chicory, JS/browser, Wasmtime-as-Core, embedded engines).

Both provider classes sit behind the same `ComponentRuntime` interface.
The portable class sits above a narrow `CoreRuntime` HAL that abstracts
just the Core-Wasm embedding operations WasmCM needs.

**Wasmtime deliberately gets two providers**: a thin native-CM
delegating provider, and a portable provider that treats Wasmtime as a
Core-only engine. The two do not nest.

## Context

An earlier integration packaged the WasmCM runtime-guest as a component
and instantiated it through `wasmtime::component::Linker`. The
callback path then needed access to internal Core exports of the
component instance (e.g. `wasmcm_dispatch_host_func`), which wasmtime
refuses to expose (wasmtime #13976) because doing so would breach the
semantic membrane wasmtime places around component-owned core
instances.

The correct conclusion is not "wasmtime should expose internal core
exports." It is "WasmCM should not be running its own Component Model
implementation inside another Component Model implementation." When
WasmCM owns CM semantics, the underlying engine — including wasmtime —
should be treated as a Core Wasm engine.

The nesting anti-pattern also appeared in
[ADR-013](ADR-013-wamr-core-engine-port-scope.md) Blocker-3, which
proposed pulling wasmtime into `hosts/wamr-cm/` to parse
`adapter-wasm-cm.wasm` before handing cores to WAMR. Under this ADR
that path is rejected: WAMR runs the portable CM impl over its own
Core Wasm surface, or it doesn't ship.

## Decision

### Provider taxonomy

```
                         Application
                              |
                              v
                         WasmCM API
                              |
                       ComponentRuntime
                              |
              +---------------+---------------+
              |                               |
              v                               v
      Native CM Providers             Portable WasmCM
              |                               |
              v                          CoreRuntime HAL
      wasmtime::component::*                  |
                                 +------------+------------+
                                 |            |            |
                                 v            v            v
                          Wasmtime Core    WAMR       Chicory
                                                       browser
                                                       future
```

### Two Wasmtime providers

- **`wasmtime-native`** — thin adapter over `wasmtime::component::*`.
  Wasmtime owns CM semantics. Does not touch internal core instances.
- **`wasmtime-core`** — WasmCM's portable CM implementation over
  `wasmtime::Module` / `Linker` / `Instance` / `Func` / `Memory`.
  WasmCM owns CM semantics; internal exports like
  `wasmcm_dispatch_host_func` are ordinary Core exports here, and
  accessing them through `wasmtime::Instance` breaches no boundary
  because no component boundary exists.

### Interfaces are separate

`ComponentRuntime` describes what WasmCM offers its consumers.
`CoreRuntime` describes what the portable provider requires from an
underlying Core Wasm engine. The two interfaces MUST NOT be merged.
The `CoreRuntime` HAL is derived empirically from WAMR + Chicory +
Wasmtime-Core requirements, not designed speculatively.

### Provider selection

Consumers may pin `native`, `portable`, or `auto`. `auto` prefers
`native` when a native-CM provider is registered; otherwise falls
back to portable over the available Core runtime. Whichever provider
was selected MUST be observable via runtime introspection.

### Never-nest invariant

The portable provider MUST NOT depend on being instantiated through
another Component Model implementation. The native provider MUST NOT
attempt to obtain or invoke internal core exports of a component
instance owned by the underlying native runtime.

## Consequences

### Positive

- The wasmtime `get_core_export` ask (#13976) can be withdrawn.
  **Empirically demonstrated (2026-07-27)** by the Phase-3 headline
  test
  [`hosts/wasmtime-core/tests/dispatch_export.rs`](../../hosts/wasmtime-core/tests/dispatch_export.rs)
  (`wasmcm_dispatch_host_func_is_an_ordinary_core_export`), which
  boots `wasmcm_runtime_guest.wasm` on the new
  [`WasmtimeCoreRuntime`](../../hosts/wasmtime-core/src/lib.rs) and
  reaches for `wasmcm_dispatch_host_func` via vanilla
  `wasmtime::Instance::get_export` + `get_typed_func<(u64, u32, u32,
  u32, u32, u32), u32>` — no `wasmtime::component::*` API involved,
  no wasmtime membrane in the way. See also
  [Phase-1 provider inventory §1.2b](../phase-1-provider-inventory.md).
- WAMR / Chicory / JS / embedded targets get a single portable
  implementation. Consumers write the same code against
  `ComponentRuntime` for every backend.
- Wasmtime-native remains available where its performance and
  conformance matter; portable-over-wasmtime-core is available for
  differential testing and dev workflows.
- Differential testing across `wasmtime-native` vs
  `wasmcm+wasmtime-core` vs `wasmcm+WAMR` vs `wasmcm+Chicory` becomes
  a first-class test mode — with `wasmtime-native` as a high-quality
  comparison implementation (though the CM spec, not wasmtime, is the
  ultimate arbiter of correctness).

### Negative

- `hosts/wamr-cm/`'s current wasmtime-shim scaffolding
  (`b5d2a19`, `ec5c73b`, `4dcd5f3`) is thrown away or archived. A new
  `hosts/wamr-core/` or renamed `hosts/wamr-cm/` implements the Core
  HAL surface WAMR needs, and the portable CM impl runs over it.
  ~1500 LOC of WAMR-specific work redirects.
- `hosts/rust-cm/` today implements `wasmcm:host/core-engine` against
  `wasmtime::component::*`. This becomes the **native** provider
  (thin, delegating). A **new** `hosts/wasmtime-core/` (or extension
  of `hosts/rust/`) is needed for the portable path.
- Reentrancy semantics must be explicitly modelled and validated by
  WasmCM — a Core runtime that permits arbitrary reentrant calls does
  not imply those calls are legal at CM semantics. This is a dedicated
  conformance work item (§Reentrancy below).

### Neutral

- `hosts/js-cm/`, JVM / Endive, and any browser/embedded work already
  fit the portable-over-Core model unchanged. Their existing
  implementations sit under the new `ComponentRuntime` /
  `CoreRuntime` boundary without semantic changes.

## Reentrancy note

The current callback path involving `wasmcm_dispatch_host_func` must
be traced and each transition catalogued (current component,
current core instance, CM call state, canon lift/lower boundary,
component exit / entry / suspended activation, trap state). The
portable impl must enforce the same observable constraints regardless
of Core backend. This is a Phase-7 conformance work item, not a
Phase-1 refactor blocker.

## Implementation plan

Phased per the source proposal:

1. **Phase 1 — Extract abstractions.** Inventory existing code,
   define the `ComponentRuntime` and `CoreRuntime` boundaries, do not
   change behavior. Output: an inventory + boundary spec document.
2. **Phase 2** — Refactor WAMR + Chicory behind `CoreRuntime`.
3. **Phase 3** — Implement `WasmtimeCoreRuntime` using ordinary
   Wasmtime Core APIs; verify runtime-guest instantiation, internal
   export access, and `wasmcm_dispatch_host_func` all work; existing
   portable-CM tests continue to pass. This eliminates the need for
   the wasmtime `get_core_export` API.
4. **Phase 4** — Implement `WasmtimeNativeComponentRuntime` (thin
   adapter over `wasmtime::component::*`). **Complete (2026-07-27).**
   Landed as [`hosts/wasmtime-native/`](../../hosts/wasmtime-native/):
   owns `wasmtime::Engine` (component-model ON) + `Store<HostState>` +
   `Linker<HostState>` + separate `Component` / `Instance` storage.
   `compile` and `instantiate` are real bodies (`Component::from_binary`
   and `Linker::instantiate`); `get_export` / `call` remain
   `Unsupported`-stubbed in step with Phase-2 / Phase-3. Composes over
   `hosts/rust-cm/` (the wit-bindgen linker-installer utility) via
   `linker_mut()`. See
   [Phase-1 provider inventory §1.3b](../phase-1-provider-inventory.md).
5. **Phase 5** — Provider selection (`native` / `portable` / `auto`)
   with introspection exposing the resolved choice.
   **Complete (2026-07-27).** Landed as
   [`crates/wasmcm-selector/`](../../crates/wasmcm-selector/):
   `SelectionMode { Native, Portable, Auto }` +
   `SelectionConfig { mode, prefer: Option<&'static str> }` +
   `select() -> Result<SelectionResult, SelectionError>` with an
   enum-based [`SelectionResult`] (one variant per feature-gated
   provider) that delegates `describe()` / `kind()` / `name()` to the
   underlying `ComponentRuntime` impl. Two Cargo features today:
   `wasmtime-core` (Phase 3) and `wasmtime-native` (Phase 4). `Auto`
   prefers Native, falls back to Portable; `prefer` pins a specific
   `PROVIDER_ID`; diagnostics list every registered provider so
   misconfigured builds get an actionable error. Design chose an
   enum over `Box<dyn ComponentRuntime>` because the trait's four
   associated types are not object-safe by default and the finite
   provider set from §Two Wasmtime providers makes an enum the direct
   match — an `AnyComponentRuntime` wrapper trait (with type-erased
   handles) plus a `select_boxed()` entry point remains available for
   a later phase if full trait-object dispatch is demanded. See
   [Phase-1 provider inventory §5.5](../phase-1-provider-inventory.md).
6. **Phase 6** — Differential test harness across all four provider
   configs. **Complete (2026-07-27).** Landed as a new
   [`harness` module](../../tests/differential/src/harness.rs)
   inside the existing `tests/differential/` workspace member, with
   the headline sweep in
   [`tests/differential/tests/e2e.rs`](../../tests/differential/tests/e2e.rs).
   Runs every checked-in fixture under
   [`tests/differential/fixtures/`](../../tests/differential/fixtures/)
   through every provider enabled by feature flag (`wasmtime-core`,
   `wasmtime-native`, `mock`; `wamr` reserved) and emits a
   deterministic `DifferentialReport` labelling each provider's
   outcome at every stage of the trait pipeline (compile →
   instantiate → get_export → call). `ProviderDriver` is the
   object-safe adapter that erases `ComponentRuntime`'s associated
   types so the runner can carry a heterogeneous provider set.
   Baseline defaults to `wasmtime-native` (falls back to
   `wasmtime-core`); non-baseline providers are classified `Agrees`
   / `Expected(reason)` / `Unexpected { stages }` /
   `Baseline` / `NoBaseline`. Phase-3 stub responses from
   `wasmtime-core` and `wasmcm-portable` are pre-declared as
   expected divergences today; the strict "compile+instantiate must
   succeed on every provider" and "call results match across
   providers" assertions ride as `#[ignore]`d tests that flip green
   when the trait bodies grow past their Phase-1 placeholder shapes
   (`ComponentValue` / `ImportBag`). See
   [Phase-1 provider inventory §5.6](../phase-1-provider-inventory.md).
7. **Phase 7** — Reentrancy audit. **Complete (2026-07-27)** —
   audit landed at
   [`docs/reentrancy-audit.md`](../reentrancy-audit.md);
   findings promoted to
   [ADR-015](ADR-015-reentrancy-invariants.md) (status: **Accepted**
   2026-07-27 — enforcement landed alongside the promotion; see
   [ADR-015 §Landing note](ADR-015-reentrancy-invariants.md) for
   per-gap code pointers).  Diagnostic-only Gap-F fix (name the
   `InstanceOwner` in `PostReturnDebtViolation` messages) landed
   inline in Phase 7; enforcement for gaps A / B / C / D / E landed
   as ADR-015 follow-ups (Runtime-scoped MAY_ENTER guard, two new
   `RuntimeError` reentrancy arms, `EngineCapabilities.caller_mediated_call`
   bit gating the async-callback trampoline synthesis, `with_state`
   `RefCell` alias trap).  All five test skeletons in
   [`crates/wasmcm-runtime/tests/reentrancy_invariants.rs`](../../crates/wasmcm-runtime/tests/reentrancy_invariants.rs)
   un-`#[ignore]`d and passing.
8. **Phase 8** — WasmOS integration (FeatureCreature-driven selection,
   exposed through the WasmOS service graph). **Complete (2026-07-27).**
   Landed in the sibling
   [`~/git/wasmos/`](https://github.com/tegmentum/wasmos) workspace as
   two new crates and one extension:
   - [`crates/wasmos-cm-selector/`](../../../wasmos/crates/wasmos-cm-selector/)
     bridges FeatureCreature output
     ([`wasmos_machine::BootstrapCapabilities`](../../../wasmos/crates/wasmos-machine/src/lib.rs)
     `has_native_component_model` / `MachineGraph::component_model_native`)
     to `wasmcm-selector`'s `SelectionMode`, forwards this crate's
     `wasmtime-core` and `wasmtime-native` features to the underlying
     selector features, and exposes `run_bootstrap_with_cm` — a wrapper
     around
     [`wasmos_init::run_bootstrap`](../../../wasmos/crates/wasmos-init/src/lib.rs)
     that resolves a `ComponentRuntime` provider at the state
     machine's `INSTANTIATING` slot and remaps selector errors onto
     `InitError::ProviderInstantiationFailure`.
   - The
     [`wasmos_inspect::Inspect`](../../../wasmos/crates/wasmos-inspect/src/lib.rs)
     surface (Phase 10) gained a `with_component_model_selection`
     builder + `component_model_selection()` getter returning the
     `WitComponentModelSelection` mirror, and a
     `render::render_component_model_selection` helper that emits
     the §10 text form (`component-model: provider: <name>` with a
     `core-runtime: <engine>` line on Portable providers, or
     `provider: (unbound)` when no CM was selected).
   - Verified matrix: e2e integration tests in
     [`wasmos-cm-selector/tests/e2e.rs`](../../../wasmos/crates/wasmos-cm-selector/tests/e2e.rs)
     confirm the default `Auto` mode picks `wasmtime-native` when
     built with `--features wasmtime-native`, falls back cleanly to
     `wasmtime-core` when only that feature is on, and errors as
     `InitState::Instantiating` /
     `InitErrorCause::ProviderInstantiationFailure` on default-
     features (no providers). An operator-forced `Native` mode with
     only the Portable provider available refuses cleanly per
     ADR-014 §9 "explicit mode is stricter than auto." See
     [Phase-1 provider inventory §5.7](../phase-1-provider-inventory.md).

## Design principles

- **Native where useful, portable where necessary.** Do not replace
  high-quality native CM impls for architectural purity alone.
- **Core-only runtimes are first-class.** WasmCM's differentiator is
  bringing CM to runtimes that don't have it.
- **No nested-implementation requirement.** Portable WasmCM must not
  depend on running inside another CM impl.
- **One public abstraction.** Consumers see one API regardless of
  backend.
- **Provider choice is observable.** Auto-selection must never make
  the resolved architecture opaque.
- **Portable semantics belong to WasmCM.** When running over Core, the
  engine supplies mechanisms; WasmCM enforces CM semantics.
- **Runtime-specific escape hatches stay below the HAL.** Backend
  details do not leak upward.

## Non-goals

- This ADR does not standardize the Core-Wasm-embedding contract
  needed for a conforming external CM. That question — "what is the
  minimum embedding contract required to implement a conforming
  Component Model externally?" — is a valuable standards follow-up
  that WasmCM's stabilized `CoreRuntime` HAL will empirically inform,
  but it must not gate the provider refactor.
- This ADR does not specify the exact `CoreRuntime` HAL surface. That
  is derived in Phase 1 from actual WAMR / Chicory / Wasmtime-Core
  requirements.
