# WAMR host-side table / memory mutation: intentional design + workaround

**Status:** Documented WAMR-DESIGN. Not fixable by upstream contribution —
WAMR core maintainers have publicly declined the surface for 5+ years
and pointed embedders at a guest-side workaround instead.

**Last verified against:** `bytecodealliance/wasm-micro-runtime` `main`
branch (June 2026 fetch) — behaviour unchanged from `v1.1.0` (bundled
by `wamr-rust-sdk` tag `v1.1.0`, workspace-pinned in
`hosts/wamr-cm/Cargo.toml`).

## The gap from the CM side

`HostEngine::table_grow(t, delta, init)` and
`HostEngine::table_set(t, index, value)` — both required by the ADR-014
boundary — return `Error::UnsupportedFeature` on the WAMR backend.
`HostEngine::memory_grow` **is** wired (via `wasm_runtime_enlarge_memory`
in the `wasm_export.h` embedder API), but the sibling wasm-c-api
`wasm_memory_grow` is refused by WAMR for the same reason as the
table pair, and the design pattern that applies to all three is the
same.

- `HostEngine::table_grow` → `Error::UnsupportedFeature`. See
  `hosts/wamr-cm/src/lib.rs::table_grow` and
  `ffi::upstream_status::TABLE_GROW`.
- `HostEngine::table_set` → `Error::UnsupportedFeature`. See
  `hosts/wamr-cm/src/lib.rs::table_set` and
  `ffi::upstream_status::TABLE_SET`.

## Why WAMR won't add these — the maintainer position

This is **not** an accidental omission. WAMR's public documentation
lists these APIs under an "unsupported list" section with the
rationale (verbatim from
[`doc/wasm_c_api.md`](https://github.com/bytecodealliance/wasm-micro-runtime/blob/main/doc/wasm_c_api.md)):

> Currently growing a table or memory by wasm opcode is supported and
> it is not supported to grow them by host-side function callings.

Two open issues carry the direct maintainer statements:

- [**Issue #646 — Missing wasm-c-api functions**](https://github.com/bytecodealliance/wasm-micro-runtime/issues/646)
  (opened 2021-06-02, still open). `lum1n0us` (Intel, WAMR core):
  > "We will treat it as a design limitation until implementing the
  > GC feature."

  Later, after the GC feature landed in WAMR 2.0:
  > "The missing APIs have been partially implemented, but there are
  > still some grow APIs that are not supported. Additionally, the
  > current design does not support importing/exporting `wasm_table_t`,
  > which may be a limitation for some use cases. Marking this as
  > stale due to long inactivity."

- [**Issue #1310 — Memory access through wasm-c-api**](https://github.com/bytecodealliance/wasm-micro-runtime/issues/1310)
  (still open). `xujuntwt95329` (Intel, WAMR core):
  > "we prefer another approach to implement memory.grow: You can
  > write an export function with `__builtin_wasm_memory_grow`
  > intrinsic and link with the wasm module, and from the host side
  > you can invoke the exported function to achieve the memory grow,
  > **this should be safer than directly expose the `wasm-c-api`**"

  And `lum1n0us` in the same thread:
  > "**There is currently no plan to support growing memories and
  > tables directly from the host side in WAMR.** As a safer
  > workaround, you can export a function that uses
  > `__builtin_wasm_memory_grow` and invoke that from the host."

The
[`LOG_WARNING("Calling wasm_table_grow() by host is not supported...")`](https://github.com/bytecodealliance/wasm-micro-runtime/blob/main/core/iwasm/common/wasm_c_api.c)
was added by Wenyong Huang (Intel) in
[PR #676](https://github.com/bytecodealliance/wasm-micro-runtime/pull/676)
in July 2021 and has been reaffirmed by the maintainer team since. Do
not file a "please add this" issue — one already exists, has been
answered, and has been left open as informational.

## The maintainer-blessed workaround: guest-side proxy exports

The pattern WAMR core recommends: **bake a small proxy export into
the guest that performs the operation via WASM opcodes, then invoke
that export from the host through the normal
`HostEngine::call` path.** Concrete shape:

```wat
;; In the guest module — a thin proxy over the WASM opcodes:
(module
  (table (export "t") 1 funcref)
  (memory (export "m") 1)

  ;; delta_pages -> old_pages (or -1 on failure)
  (func (export "__host_memory_grow") (param i32) (result i32)
    local.get 0
    memory.grow)

  ;; delta_slots -> old_size (or -1 on failure)
  (func (export "__host_table_grow") (param i32) (result i32)
    ref.null func
    local.get 0
    table.grow $t)

  ;; index, funcref_index -> ()
  (func (export "__host_table_set") (param i32 i32)
    local.get 0
    local.get 1
    ref.func $target        ;; or table.get from another slot
    table.set $t)
  ...)
```

The host then does:

```rust
let grow = engine.instance_export_func(instance, "__host_table_grow")?;
let result = engine.call(grow, &[Value::I32(delta as i32)])?;
```

This works today on the pinned wamr-sys because:
- `HostEngine::call` on a `WamrFunctionRef::Sdk` uses the fully-wired
  `wasm_runtime_call_wasm` path (see `hosts/wamr-cm/src/lib.rs`).
- The opcodes themselves are supported by every WAMR execution mode
  (interpreter, fast-JIT, LLVM-JIT, AoT).
- No embedder-API extension is required.

The downside is that the guest must be complicit — it has to declare
the proxy exports. For our CM guests (adapter-wasm-cm, wasi-p2 crates)
we control the guest source, so this is a manageable convention. For
arbitrary host-provided guests it means either (a) a link-time
wat/wasm preamble that injects the proxies, or (b) accepting that
those guests can't be grown host-side on the WAMR backend.

## Practical impact on WasmCM

Every guest we ship today (`adapter-wasm-cm`, wasi-p2 crates,
component-model runtime glue) manages its own tables + memory via
in-guest allocators and never asks the host to grow them. Under that
constraint the `Error::UnsupportedFeature` returns from
`HostEngine::table_grow` / `HostEngine::table_set` are unreachable —
the CM runtime never invokes those trait methods.

If a future ADR-014 consumer needs host-side table/memory mutation on
the WAMR backend:

1. Add proxy exports to the affected guest.
2. Route the host call through `instance_export_func` +
   `HostEngine::call` on the proxy.
3. Don't wait for upstream WAMR to lift the restriction — the wait is
   effectively indefinite.

## v128 native-symbol signatures — a separate, softer gap

`ffi::upstream_status::V128_NATIVE_SYMBOL` classifies the missing
v128 letter in `check_symbol_signature` as WAMR-GAP. Unlike the
grow/set decisions above there's no explicit "won't fix" from the
maintainers and no long-lived open issue — just the multi-year
`/* TODO: a v128 parameter */` in the source. The likely reason it
hasn't landed is the ABI cost: `wasm_runtime_register_natives_raw`'s
`void(exec_env, uint64* args)` convention gives one u64 per param,
and v128 needs two. Wiring it in requires either an ABI break to that
signature (touches every embedder) or a parallel `_v128`
registration function with a new ABI.

A PR for the v128 signature letter is plausible — an ABI-additive
approach (new `wasm_runtime_register_natives_v128_raw` or similar)
would preserve backwards-compatibility. But it's a larger surface
than the "small missing accessor" pattern that fits well as an
external contribution, and worth pre-flighting with the maintainers
in a discussion thread before writing code.

For WasmCM today the practical block on v128 comes from a different
layer: the pinned wamr-sys builds WAMR without SIMD enabled, so
`(param v128)` modules fail to *load* well before the trampoline
sees a v128. Enabling SIMD in the build config is a prerequisite
for exercising even a hypothetical v128 native signature — which
would itself only close the loop if the upstream contribution
landed.
