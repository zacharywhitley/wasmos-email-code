# ADR-016 — WAMR Guest-Proxy Convention for Host-Side Table Mutation

- Status: **Accepted**
- Date: 2026-07-30
- Depends on: [ADR-013](ADR-013-wamr-core-engine-port-scope.md) (WAMR
  port scope + Blocker 1 — the source of the gap), [ADR-014](ADR-014-provider-architecture.md)
  §HostEngine (the trait surface this ADR completes on the WAMR backend).
- Sourced from: [`docs/wamr-table-mutation-upstream-gap.md`](../wamr-table-mutation-upstream-gap.md)
  (upstream-research summary — this ADR promotes its findings to a
  durable design decision).
- Related: `hosts/wamr-cm/src/lib.rs`, `hosts/wamr-cm/src/proxy_inject.rs`
  (new), `crates/wasmcm-host-api/src/engine.rs`
  (`EngineCapabilities`).

## Summary

The `HostEngine::table_grow(t, delta, init)` and
`HostEngine::table_set(t, index, v)` trait methods on the WAMR
backend route through **guest-exported proxy functions** whose names
and signatures follow a fixed convention (`__wasmcm_proxy__table_*`,
below). When a guest module declares the proxies, `WamrEngine`
caches their handles at `instance_export_table` time and invokes
them via `HostEngine::call` from `table_grow` / `table_set`. When
they are absent the trait methods return
`Error::UnsupportedFeature` with a diagnostic naming the missing
proxy symbol.

A new `EngineCapabilities::host_side_table_mutation: bool` field
lets callers branch on backend capability without probing each
method — WAMR advertises `false` (native APIs refused), wasmtime-
core / mock advertise `true` (native `Table::grow` + `Table::set`).

An opt-in **proxy injector** (`hosts/wamr-cm/src/proxy_inject.rs`)
uses `wasm-encoder` + `wasmparser` to rewrite an arbitrary core
wasm module: for every exported table it appends the proxy funcs
and exports them under the convention names. Consumers who cannot
edit their guest source call `inject_wamr_proxies(bytes)` before
`WamrEngine::compile`.

## Context

ADR-014's `HostEngine` trait requires `table_grow` and `table_set`
to be implementable on every backend. Upstream research
([`docs/wamr-table-mutation-upstream-gap.md`](../wamr-table-mutation-upstream-gap.md))
established that WAMR maintainers have publicly declined to expose
these operations from the C embedder API for 5+ years, on the
grounds that host-side mutation is "safer" delegated to WASM
opcodes invoked via guest exports. WAMR core team quotes (see the
gap doc for links):

> "There is currently no plan to support growing memories and
> tables directly from the host side in WAMR. As a safer
> workaround, you can export a function that uses
> `__builtin_wasm_memory_grow` and invoke that from the host."

The workaround shape is well-defined but the *specifics* — proxy
naming, signatures, multi-table handling, null-init handling,
externref support — are not standardised anywhere. Different
consumers baking incompatible proxies would defeat the purpose;
`WamrEngine` needs a fixed convention to look up.

At the time of writing, nothing in the workspace's CM composition
(`crates/wasmcm-runtime`, `crates/wasmcm-runtime-guest`) actually
calls `HostEngine::table_grow` / `table_set` on the underlying core
engine — the trait methods exist to satisfy the `wasmcm:host/engine`
WIT surface for guests that reach through it. So the immediate
runtime impact of the WAMR gap is zero. This ADR pre-lands the
convention + machinery so that when a first real consumer appears
(component that reaches through the WIT surface + expects
table.grow to work on the WAMR backend) it works without further
design.

## Decision

### 1. Proxy naming convention

For every exported table `<name>` in a guest module, the guest MAY
export up to two proxy functions:

| Purpose      | Exported symbol                                        | Signature                              |
|--------------|--------------------------------------------------------|----------------------------------------|
| `table.grow` | `__wasmcm_proxy__table_grow__<name>`                   | `(param i32 i32) (result i32)`         |
| `table.set`  | `__wasmcm_proxy__table_set_funcref__<name>`            | `(param i32 i32)`                      |

Semantics:

**`table_grow(delta_slots: i32, init_funcref: i32) -> i32`**

- `delta_slots`: pages to add.
- `init_funcref`: the guest's own funcref-table index to use as
  init for the new slots, OR `-1` (as `i32`, i.e. `0xFFFFFFFF`) to
  init with `ref.null func`.
- Returns the pre-grow size (`table.grow` opcode's return value)
  or `-1` on failure.
- Traps only if `init_funcref != -1` and the index is out of
  range.

**`table_set_funcref(index: i32, funcref: i32)`**

- `index`: destination slot.
- `funcref`: source funcref-table index, OR `-1` for
  `ref.null func`.
- Traps on out-of-range for either index (matches `table.set`
  opcode).
- No return.

Externref tables are not covered by this convention. Handing a
guest-visible externref index to a proxy requires a per-instance
externref-map the guest doesn't own, and no consumer in this
workspace uses externref tables. When a consumer needs it, add a
sibling `__wasmcm_proxy__table_set_externref__<name>` with a
compatible u32-index arg and extend `WamrEngine` accordingly.

Memory-grow is **not** covered by this ADR — WAMR's own
`wasm_runtime_enlarge_memory` (declared in `wasm_export.h`, not the
declined `wasm_c_api.h` symbol) is a live embedder API and is
already wired by `HostEngine::memory_grow` on the WAMR backend
(see `ffi::upstream_status::MEMORY_GROW`). No proxy required.

### 2. Canonical proxy body

For a guest with `(table (export "t") 1 funcref)` the injector
emits:

```wat
(func $__wasmcm_proxy__table_grow__t (param i32 i32) (result i32)
  ;; init = ref.null func if arg1 == -1, else table.get $t arg1
  (local $ref funcref)
  local.get 1
  i32.const -1
  i32.eq
  (if
    (then
      ref.null func
      local.set $ref)
    (else
      local.get 1
      table.get $t
      local.set $ref))
  local.get $ref
  local.get 0
  table.grow $t)

(func $__wasmcm_proxy__table_set_funcref__t (param i32 i32)
  (local $ref funcref)
  local.get 1
  i32.const -1
  i32.eq
  (if
    (then
      ref.null func
      local.set $ref)
    (else
      local.get 1
      table.get $t
      local.set $ref))
  local.get 0
  local.get $ref
  table.set $t)

(export "__wasmcm_proxy__table_grow__t"       (func $__wasmcm_proxy__table_grow__t))
(export "__wasmcm_proxy__table_set_funcref__t" (func $__wasmcm_proxy__table_set_funcref__t))
```

The injector `hosts/wamr-cm/src/proxy_inject.rs` emits the
byte-equivalent through `wasm-encoder`.

### 3. `EngineCapabilities::host_side_table_mutation`

Extends the existing `EngineCapabilities` struct with:

```rust
pub struct EngineCapabilities {
    // ...existing fields...

    /// `true` when the backend can implement `HostEngine::table_grow`
    /// / `table_set` from native code without cooperation from the
    /// guest module. `false` when the backend needs guest-exported
    /// proxies per ADR-016 to satisfy those trait methods. When
    /// `false`, callers can pre-check whether a specific instance
    /// supports the operation by looking for a matching
    /// `__wasmcm_proxy__table_*__<name>` export.
    pub host_side_table_mutation: bool,
}
```

Per-backend values:

| Backend           | Value    | Rationale                                               |
|-------------------|----------|---------------------------------------------------------|
| wasmtime-core     | `true`   | `wasmtime::Table::grow` + `set` are supported.          |
| mock              | `true`   | Fully-in-memory adapter; table state is Rust.           |
| endive            | `true`   | JVM-side table model is host-controlled.                |
| js (browsers)     | `false`  | WebAssembly.Table.prototype.grow exists but a hostcall  |
|                   |          | shim would require a bespoke JS bridge — same "opt-in   |
|                   |          | proxy" applies. Follow-up ADR if needed.                |
| wamr              | `false`  | This ADR's target.                                      |
| rust-cm           | `true`   | Wraps wasmtime-core.                                    |

### 4. `WamrEngine` wiring

- `instance_export_table(instance, "t")` best-effort looks up
  `__wasmcm_proxy__table_grow__t` and
  `__wasmcm_proxy__table_set_funcref__t`. Both are cached on the
  `WamrTableRef` as `Option<FuncHandle>`.
- `HostEngine::table_grow(t, delta, init)`:
  - If `WamrTableRef.grow_proxy.is_some()`: convert `init` to the
    proxy's `i32` init-funcref-index (`-1` for
    `Value::FuncRef(None)`, guest-side lookup for
    `Value::FuncRef(Some(_))` — deferred, see §6), invoke via
    `HostEngine::call`, return the proxy's `i32` result cast to
    `u32`. `-1` from the proxy becomes `Error::Trap(Other("table.grow refused"))`.
  - Else: `Error::UnsupportedFeature` naming the missing proxy
    symbol and referencing this ADR + the ADR-013 gap doc.
- `HostEngine::table_set`: same shape, with the set proxy.

### 5. Proxy-injector opt-in

`WamrEngine::compile(bytes)` does **not** rewrite by default —
rewriting arbitrary user wasm at compile time is a footgun (fails
on malformed modules, changes hashes, complicates cache-key
invariants). Instead, `hosts/wamr-cm/src/proxy_inject.rs` publishes
a standalone helper:

```rust
pub fn inject_wamr_proxies(bytes: &[u8]) -> Result<Vec<u8>, InjectError>;
```

Consumers who want the WAMR backend to satisfy `table_grow` /
`table_set` on their guests call `inject_wamr_proxies` before
`engine.compile`. `WamrEngine::compile_with_proxies(bytes)`
convenience method wraps the pattern.

Guests that already export the proxies (either hand-authored or
compiled from a language that emits them) work with `compile()`
directly — the injector is only for after-the-fact rewriting.

### 6. Deferred / follow-up items

- **`Value::FuncRef(Some(FuncHandle))` init:** the current design
  handles null init only. Passing a non-null init requires mapping
  the host's `FuncHandle` back to a guest-side table index that
  identifies the same funcref — no straightforward way to do this
  without extending the convention (e.g. a `__wasmcm_proxy__table_
  register_funcref__<name>` that returns an index). **Deferral cost
  today is zero:** a workspace-wide grep (`grep -rn '\.table_grow.*
  FuncRef(Some\|\.table_set.*FuncRef(Some' crates/ adapters/ hosts/
  tests/`) at commit 61c3efe returns no hits, and the
  `wasmcm-runtime-guest::host_engine::{table_grow, table_set}` WIT
  surface passes `Value` through verbatim — no CM composer generates
  non-null-init calls today.  Will reopen when a first consumer
  appears; smoke `wamr_table_grow_with_non_null_funcref_init_refused`
  in `hosts/wamr-cm/tests/smoke.rs` locks the refusal wording in the
  meantime.
- **Externref proxies:** the sibling `_table_set_externref_` proxy
  mentioned in §1 is not part of this ADR's landing.  **Deferral cost
  today is zero:** a workspace-wide grep at commit 1b16302 shows no
  callers pass `Value::ExternRef(Some(_))` to `HostEngine::table_grow`
  or `table_set` — the same "no CM composer generates non-null-init
  calls today" finding that closed the FuncRef(Some) deferral.  Will
  reopen when a first consumer appears; smoke
  `wamr_table_set_externref_refused` locks the refusal wording.
  Related but separate: `HostEngine::table_get` on non-funcref-typed
  tables (e.g. an exported `(table 1 externref)`) refuses because
  wamr-sys / upstream `wasm_export.h` exposes only
  `wasm_table_get_func_inst` — a generalized
  `wasm_runtime_get_table_elem` would need to land upstream first.
  Smoke `wamr_table_get_on_externref_table_refuses` locks that path.
- **Cross-backend proxy uniformity:** if a JS backend needs the
  same escape hatch, the convention should be identical there — no
  per-backend prefix. This ADR's naming was chosen with that in
  mind (`__wasmcm_proxy__` — no `wamr` in the name).
- **Standard-library integration:** a future `wasmcm-runtime-guest`
  build-time helper could auto-inject the proxies for every table
  the crate declares, so end users get the WAMR-compat for free.
  Not part of this ADR — see
  [`docs/wamr-proxy-auto-injection-scoping.md`](../wamr-proxy-auto-injection-scoping.md)
  for the four candidate paths (build.rs recursion, opt-in
  `build.rs` helper crate, proc-macro, link-time export hint) and
  why the current landing keeps this deferred until a first
  consumer motivates Path B (the opt-in helper crate).

## Consequences

**Positive:**

- WAMR backend can satisfy the full ADR-014 trait including
  `table_grow` / `table_set` when guests cooperate.
- Callers get a clean capability-advertisement path
  (`EngineCapabilities::host_side_table_mutation`) rather than
  probing individual methods.
- No upstream WAMR contribution required; no wait on a
  contribution that would be rejected anyway.
- The convention is engine-agnostic — the same proxy exports
  unblock any future backend with the same limitation.

**Negative:**

- Guest cooperation is required. Third-party components not built
  with the injector applied can't use `table_grow` / `table_set`
  on the WAMR backend. The `UnsupportedFeature` diagnostic names
  the missing proxy symbol so the failure is actionable.
- Init-funcref support is null-only in this landing; non-null init
  requires a follow-up.
- One more module-rewrite surface (`inject_wamr_proxies`) that
  needs to keep pace with wasm-encoder / wasmparser API changes.

**Neutral:**

- No behavioural change on backends where
  `host_side_table_mutation == true`. Callers that already work
  keep working.
- ADR-013 Blocker-1 stays open on the "there's a gap" reading; this
  ADR closes it on the "here's how we live with the gap" reading.
