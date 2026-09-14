# `wasmcm:host/component-runtime` — a Component-Model-level host interface

**Status:** Accepted (2026-07-27). Formalized alongside ADR-014's
`ComponentRuntime` trait growth in `wasmcm-runtime-api`.

**WIT peer:** [`wit/adr-014/component-runtime.wit`](../wit/adr-014/component-runtime.wit)
(`wasmcm:host-adr014/component-runtime@0.2.0`) — the WIT companion to
the Rust `wasmcm_runtime_api::ComponentRuntime` trait; the two are
byte-interchangeable (same variant tags, same arm order, same field
names). Package name deliberately distinct from `wasmcm:host@0.1.0` so
the pre-ADR-014 `hosts/rust-cm/wit/` bindings coexist with the new
one; the `@0.2.0` tag matches
`wasmcm_runtime_api::COMPONENT_RUNTIME_WIT_VERSION`.

**Rust companion:** [ADR-014 §ComponentRuntime](decisions/ADR-014-provider-architecture.md)
— the Rust-side trait definition + provider taxonomy this WIT peer
reflects.

## 1. Executive summary

The current `wasmcm:host/core-engine` WIT (see
[`wit/core-engine.wit`](../wit/core-engine.wit)) exposes only
wasm-engine-primitive-level operations: compile *modules*, instantiate
*modules*, memory read/write, call individual core-Wasm functions.
That level is right for `wasm-cm`'s own `runtime-guest.wasm` — which
IS a Component Model runtime, and therefore needs raw engine
primitives to do its work.

But it's the wrong level for **consumers of a CM runtime**. The most
important such consumer is `adapter-wasm-cm.wasm` (in the wasmos
repo). adapter-wasm-cm's job is to translate the portable
`wasmos:runtime/component-model` WIT contract to whichever CM
implementation the host provides. Given only `wasmcm:host/core-engine`,
adapter-wasm-cm would need to (a) embed runtime-guest as a data blob,
(b) compile and instantiate it via core-engine primitives, and
(c) proxy runtime-guest's 46 `env.host_*` imports back to
core-engine by authoring 46 dispatch handlers translating
runtime-guest's ABI. That third bullet is a ~46-op per-op
implementation exercise. The last acceptance test
([`wasmos/tests/e2e_nested_cm.rs`](../../wasmos/tests/e2e_nested_cm.rs)
initial attempt) surfaced this wall.

The **proposal**: add a sibling WIT interface,
`wasmcm:host/component-runtime`, at Component-Model level. Same
package (`wasmcm:host@0.1.0`), new interface. Any layer-2 host impl
that already knows how to run wasm-cm's runtime-guest internally
(the Rust `wasmcm-host-rust` crate at `hosts/rust/` does; a future
`wasmcm-host-js` on `hosts/js/`; a WAMR variant) grows a thin wrapper
exposing this interface. adapter-wasm-cm then imports
`wasmcm:host/component-runtime` and becomes a thin
translation layer between the portable frontend
(`wasmos:runtime/component-model`) and whichever backend the deploy
target composes with. Real portable middle-layer, one artifact,
works on every host that ships a Layer-2 impl.

## 2. Current shape — what `core-engine` gives us

Enumerated ops in [`wit/core-engine.wit`](../wit/core-engine.wit):

| Category | Ops | Level |
|---|---|---|
| Engine query | `query-engine-capabilities` | primitive |
| Modules | `compile`, `module-imports`, `module-exports` | core-Wasm module |
| Instances | `instantiate(module, imports)`, `instance-export-*` | core-Wasm instance |
| Functions | `call(func, args)`, `func-type-of` | core-Wasm function |
| Memory | `memory-read/write`, typed `memory-read/write-{u8..f64}`, `memory-size-pages`, `memory-grow`, `memory-type-of` | linear memory |
| Tables | `table-get/set/grow/size/type-of` | tables |
| Globals | `global-get/set/type-of` | globals |
| Import binding | `guest-dispatch` resource + `extern-binding` variant carrying `func-binding{type,callback-id}` | callback proxy for function imports |

**What's missing:** anything at the Component-Model layer. No CM
`component`, no CM `instance`, no `invoke(export, cm-args) ->
cm-results`. That layer *is* implemented — by runtime-guest.wasm —
but a consumer wanting to use it currently has to instantiate
runtime-guest itself and drive its `wasmcm_parse_v2` /
`wasmcm_instantiate_v2` / `wasmcm_call_export_v2` C ABI directly,
which brings runtime-guest's 46 host imports along.

The wall: **adapter-wasm-cm can't reach CM semantics from
core-engine without owning the runtime-guest-driving problem.**

## 3. Proposed shape — `wasmcm:host/component-runtime`

Same package (`wasmcm:host@0.1.0`), sibling interface. Sketch:

```wit
package wasmcm:host@0.1.0;

/// Component-Model-level primitives. Any host that satisfies this
/// interface can execute WebAssembly Component Model components —
/// whether via wasm-cm's runtime-guest.wasm running above
/// core-engine, via a native CM runtime (wasmtime, jco), or via
/// some future implementation.
///
/// This interface is DELIBERATELY at CM level, not engine level. A
/// consumer targeting this interface never sees module compile /
/// instantiate primitives, never marshals canonical-ABI bytes,
/// never wires runtime-guest imports. It sees `component`,
/// `instance`, `invoke(export, args)` — CM semantics as a
/// black box.
interface component-runtime {
    use tegmentum:common/errors@0.1.0.{error};

    resource component;
    resource instance;

    /// Opaque runtime-agnostic value passed through invoke. Mirrors
    /// `wasmos:runtime/types.value` (7 arms) — see §7 discussion for
    /// why the surface is deliberately narrow. Richer types are
    /// convention-encoded through the caller's binding layer.
    variant value {
        v-i32(s32),
        v-i64(s64),
        v-f32(f32),
        v-f64(f64),
        v-string(string),
        v-bytes(list<u8>),
        v-null,
    }

    /// A grant, not an implementation. Matches
    /// wasmos:runtime/types.capability — the shape a portable
    /// consumer passes at instantiate time. The host interprets the
    /// `name` label against its own capability registry.
    record capability {
        name: string,
        scope: option<string>,
    }

    /// Compile a component from its binary encoding.
    compile: static func(bytes: list<u8>) -> result<component, error>;

    /// Component-level export names (top-level exports the
    /// component declares).
    component-export-names: func(c: borrow<component>) -> list<string>;

    /// Instantiate a compiled component with a capability set.
    /// Callers hold the returned `instance` for their session; drop
    /// unroots.
    instantiate: static func(
        c: borrow<component>,
        caps: list<capability>,
    ) -> result<instance, error>;

    /// Instance-level export names after instantiation.
    instance-export-names: func(i: borrow<instance>) -> list<string>;

    /// Invoke a named export on an instance. Argument and result
    /// types are opaque `value` — richer types are
    /// convention-encoded.
    invoke: func(
        i: borrow<instance>,
        export-name: string,
        args: list<value>,
    ) -> result<list<value>, error>;
}
```

**What is NOT here (deliberately, MVP):**

- No `own`-shaped resources handed back through invoke (Ref-typed
  values would need `option<own<component>>` etc.; punted).
- No async — invoke returns synchronously. See wasip3 plan for the
  async story; §7 lists it as a signoff decision.
- No streaming — `list<u8>` inputs / outputs only.
- No component-level resource introspection beyond names.

**Note on `error`:** reuses `tegmentum:common/errors.error` (the
category+message record from the alignment work) so caller-side
error handling stays uniform across `core-engine`, `component-runtime`,
`wasmos:runtime/types`, and `wasi-p2:host/primitives`.

## 4. Layer stack this creates

```
wasmos:runtime/component-model            ← portable frontend contract
    ↑ exports
adapter-wasm-cm.wasm                      ← thin translation layer
    ↓ imports
wasmcm:host/component-runtime             ← NEW WIT (this proposal)
    ↓ implemented per-host language
                                              Rust: hosts/rust-cm/ + hosts/rust/
                                              JS:   hosts/js/ (existing) + thin wrapper
                                              WAMR: future hosts/wamr-cm/
runtime-guest.wasm                        ← wasm-cm's CM impl, engine-agnostic
    ↓ imports
wasmcm:host/core-engine                   ← low-level engine primitives
    ↓ implemented per-host language
Native wasm engine                        ← wasmtime / V8 / WAMR / Endive
```

Two things worth noting about the stack:

1. **adapter-wasm-cm no longer embeds runtime-guest.** The host
   implementation of `component-runtime` owns that concern (whether
   via runtime-guest internally OR via native CM primitives). The
   adapter's job shrinks to WIT translation.
2. **`core-engine` retains its purpose.** It's how runtime-guest
   talks to the wasm engine. It's also available to any consumer
   that wants raw wasm-engine access. It's not deprecated by
   `component-runtime` — the two coexist at different levels.

## 5. Per-repo impact matrix

| Repo | Change | Estimate |
|---|---|---|
| `wasm-cm` | New `wit/component-runtime.wit`. New crate `hosts/rust-cm/` grows a `component-runtime` impl (wraps runtime-guest driving using its own existing layer-1). | ~300 LOC |
| `wasmos` | `crates/adapter-wasm-cm/wit/world.wit` imports `wasmcm:host/component-runtime` (in place of / alongside `wasmos:runtime/core`). `crates/adapter-wasm-cm/src/lib.rs` shrinks: no more runtime-guest embedding, no `wasmcm_*_v2` driving — just WIT translation. `src/lib.rs` (wasmos-runtime library) adds `wasmcm-host-rust::component_runtime::add_to_linker` next to the existing linker setup. New `tests/e2e_nested_cm_portable.rs` proves the loop. | ~50 LOC + delete ~200 LOC from adapter-wasm-cm |
| `wasm-cm/hosts/js/` | Later: gains its own `component-runtime` wrapper for JS hosts. Not in this phase. | future |

## 6. Phased execution plan

| Phase | What | Acceptance |
|---|---|---|
| **A** | Add `wit/component-runtime.wit` in wasm-cm per §3. | `wit-parser` accepts. No behavioral change. |
| **B** | wasmcm-host-rust adds `component-runtime` impl. Uses its existing layer-1 (`hosts/rust/`) internally to instantiate + drive runtime-guest per Runtime. Exposes `add_to_linker` for wasmtime's Component::Linker. | New crate-local test: compile a fixture component, instantiate, invoke, assert result. |
| **C** | adapter-wasm-cm switches over. world.wit imports `component-runtime`; src/lib.rs shrinks to pure translation; runtime_guest.rs + marshal.rs delete. | `cargo component build` clean; adapter is smaller than before. |
| **D** | wasmos-runtime installs the new Layer-2 impl in the wasmtime linker alongside `host:wasmtime`. | Rust workspace builds. |
| **E** | New `tests/e2e_nested_cm_portable.rs` composes with adapter-wasm-cm + adapter-wasmtime, drives through wasmos-runtime, expects the same 42 the current Option-C e2e_nested_cm expects. | Test PASSES. |
| **F** (later) | wasm-cm/hosts/js/ or a sibling grows a JS-side `component-runtime` wrapper. adapter-wasm-cm.wasm becomes usable in browser deploys via the same composition recipe (with the JS-side wrapper as the host impl). | Playwright test in a browser downstream. |

## 7. Design decisions to sign off before Phase A

1. **`value` type — shared with `wasmos:runtime/types.value` or new/richer?**
   - Recommend: **share the 7-arm shape (v-i32/i64/f32/f64/string/bytes/null).** Keeps invoke's transport uniform across the whole stack. Richer types are convention-encoded (record → v-bytes with well-known payload; variant → v-i32 discriminator + v-bytes payload; etc.). Same rule the wasip3-plan already accepted for its MVP.
2. **Async — sync-only MVP, or invoke returns `future<result<...>>`?**
   - Recommend: **sync-only MVP.** wasip3 async is its own migration; wiring async here would cost a phase and duplicate the design decisions the wasip3 plan owns. Sync MVP unblocks Rust; async lands as a Phase G tied to wasip3-plan Phase 6.
3. **Capability translation — pass through opaque, or interpret host-side?**
   - Recommend: **pass through opaque.** The host impl receives `list<capability>` and matches on `name`. adapter-wasm-cm forwards its own `list<capability>` verbatim. Interpretation lives in one place (the host); the WIT surface is uniform.
4. **Component-export introspection — names-only for MVP, or typed?**
   - Recommend: **names-only MVP.** Match runtime-guest's current capability. Typed introspection (returning WIT-shaped signatures) needs the same design as adapter-wasmtime's `component-func.param-kinds` (landed in wasmos@02d27d1); apply the same recipe here as a follow-up if invoke type-coercion needs it.
5. **`instantiate` — belong on `component` (`c.instantiate(caps)`) or standalone (`instantiate(c, caps)`)?**
   - Recommend: **standalone static.** Matches `compile: static func(bytes)`. Callers freely mix. Consistent with core-engine's shape (`instantiate: func(m, imports)`).

## 8. Deliberately out of scope

- **Non-Rust host implementations.** JS/WAMR variants ship later; the pattern must be proven on Rust first (Phase E).
- **wasip3 async on invoke.** Sync-only MVP. Async is a wasip3-plan Phase 6 concern.
- **Component-level typed introspection.** Names-only for MVP; typed as a follow-up.
- **Ref-typed values across invoke.** No `own<component>` or `borrow<instance>` in `value`. Portable value stays a small 7-arm variant.
- **Deprecating `wasmos:runtime/core`.** It stays. Different consumers reach for different levels.
- **Repurposing `guest-dispatch`.** Stays on `core-engine`; only relevant to consumers driving raw modules with function imports (like runtime-guest itself does).

## 9. Signal to start Phase A

All of:

- Signoff on the interface shape (§3 sketch).
- Signoff on the 5 recommendations in §7 (or override each).
- Willingness to add a new sibling interface to `wasmcm:host@0.1.0`
  without a package version bump (additive per WIT rules).

## 10. Formalization (2026-07-27)

The interface landed as
[`wit/adr-014/component-runtime.wit`](../wit/adr-014/component-runtime.wit)
at `wasmcm:host-adr014/component-runtime@0.2.0`. Departures from the
§3 sketch:

- **Package split.** New name `wasmcm:host-adr014` (vs. the sketch's
  `wasmcm:host`) — keeps the pre-ADR-014 `wit/component-runtime.wit`
  (v0.1.0) alive under `hosts/rust-cm/wit/` for the wit-bindgen path
  already shipping with rust-cm; the two coexist in the tree without a
  wit-parser package-version collision.
- **`value` grew from 7 arms to 23.** The Rust ADR-014 trait is
  load-bearing here and its `ComponentValue` carries the full CM
  canonical-ABI variant set. WIT's ban on `variant` self-recursion
  means the aggregate arms carry an opaque `list<u8>` payload tagged
  with the same variant labels — see the module-level note in the
  `.wit` file.
- **`invoke` renamed `call`; `get-export` added.** Matches the Rust
  trait method-for-method. Export handles are cacheable now via a new
  `func-handle` resource.
- **`error` moved inline.** No dependency on `tegmentum:common/errors`
  or `wasmcm:host/core-engine` — the ADR-014 package is
  self-contained.

The Rust-side counterpart landed as
`wasmcm_runtime_api::ComponentValue` + `ImportBag` in
`crates/wasmcm-runtime-api/src/value.rs`. The `COMPONENT_RUNTIME_WIT_VERSION`
constant tracks the `.wit` package tag (both at `0.2.0`).
