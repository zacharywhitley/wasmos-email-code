# WAMR embedder-API gap: host-side table mutation

**Status:** Documented WAMR-GAP. Not tracked as an ADR because the scope
is a downstream contribution to upstream WAMR, not a WasmCM design
decision.

**Last verified against:** `bytecodealliance/wasm-micro-runtime` tag
`v1.1.0` (bundled by `wamr-rust-sdk` tag `v1.1.0`, workspace-pinned in
`hosts/wamr-cm/Cargo.toml`).

## The gap

`HostEngine::table_grow(t, delta, init)` and `HostEngine::table_set(t,
index, value)` — both required by the ADR-014 boundary — cannot be
implemented over WAMR today because the WAMR **embedder API**
(`wasm_export.h`) exposes no host-visible primitive for either
operation at any upstream version.

- `HostEngine::table_grow` → returns `Error::UnsupportedFeature` with a
  diagnostic naming this gap. See `hosts/wamr-cm/src/lib.rs::table_grow`
  and `ffi::upstream_status::TABLE_GROW`.
- `HostEngine::table_set` → same shape. See
  `hosts/wamr-cm/src/lib.rs::table_set` and
  `ffi::upstream_status::TABLE_SET`.

## Why the wasm-c-api shim is not a workaround

WAMR does ship a wasm-c-api-shaped `wasm_table_grow(table*, delta,
init)` in `core/iwasm/common/wasm_c_api.h`. Its implementation in
`common/wasm_c_api.c` is unconditionally:

```c
LOG_WARNING("Calling wasm_table_grow() by host is not supported");
return false;
```

`wasm_table_set` in the same file is identical. Both symbols exist to
satisfy the wasm-c-api ABI at link time; neither implements the
operation. Calling them from the host silently returns failure without
mutating the table.

## Why direct-struct mutation is not a workaround

The public `wasm_table_inst_t` struct exposes
`(elem_kind, cur_size, max_size, void* elems)`. Bumping `cur_size` and
writing into `elems` would appear to work — for the `elem_kind ==
FUNCREF` case with a naive `void*[N]` layout, `elems[i] =
func_inst_ptr` seems plausible.

It doesn't work because:
1. The `elems` layout is **intentionally opaque** per WAMR's C-header
   documentation. The interpreter and the JIT read `elems` through
   internal macros that expect specific alignments and null-encodings
   that differ from the naive interpretation.
2. WAMR maintains a shadow of `elems` in the interpreter's fast-path
   lookup tables; direct writes to `elems` do not invalidate the
   shadows. Guest `call_indirect` would read stale entries.
3. Growing a table requires reallocating both the `elems` array and any
   associated per-element metadata (import-vs-defined bit, initializer
   snapshot for `table.fill`). None of that metadata is reachable
   through the public struct.

The `global_data` field on `wasm_global_inst_t` **is** documented as
the intended embedder path for `global.set` — but tables and globals
have different internal storage models, and the analogy does not
extend.

## What the upstream contribution needs

A pair of new symbols on `wasm_export.h`:

```c
WASM_RUNTIME_API_EXTERN bool
wasm_runtime_grow_table_inst(wasm_module_inst_t module_inst,
                             uint32 table_idx,
                             uint32 delta,
                             wasm_ref_t *init_value);

WASM_RUNTIME_API_EXTERN bool
wasm_runtime_set_table_elem(wasm_module_inst_t module_inst,
                            uint32 table_idx,
                            uint32 elem_idx,
                            wasm_ref_t *value);
```

The implementations would live alongside the existing
`wasm_table_get_func_inst` in `common/wasm_memory.c` /
`wasm_native.c` and would:

- Take the per-runtime lock (`SHARED_MEMORY_LOCK` if applicable).
- Call the interpreter-side / AoT-side grow-table / set-elem routines
  that already exist for the `table.grow` / `table.set` opcodes;
  those routines correctly update all shadows.
- Return `true` on success, `false` on OOM / index-out-of-range /
  max-size-exceeded.

An `init_value == NULL` on grow should populate with the table's
declared default (null for funcref/externref). `wasm_ref_t` is
WAMR's existing opaque reference type; `NULL` is the null reference.

Filing venue: `https://github.com/bytecodealliance/wasm-micro-runtime`,
Issues, labeled `enhancement + embedder-api`. Reference this document
in the issue body so reviewers can see the concrete downstream
consumer.

## Downstream unblocking pattern

Once (if) the upstream contribution lands:

1. Bump `wamr-rust-sdk` in `hosts/wamr-cm/Cargo.toml` to a tag that
   includes the new symbols.
2. Add feature-gated `ffi::` wrappers under `hosts/wamr-cm/src/ffi.rs`
   using the same shape as the existing `wasm_runtime_get_export_*_inst`
   wrappers.
3. Replace the `UnsupportedFeature` bodies in
   `hosts/wamr-cm/src/lib.rs::{table_grow, table_set}` with calls into
   the wrappers.
4. Flip `ffi::upstream_status::{TABLE_GROW, TABLE_SET}` from `WAMR-GAP`
   to `WIRED`.
5. Add smoke tests under `hosts/wamr-cm/tests/smoke.rs` matching the
   style of the existing `wamr_table_get_non_null_funcref_round_trips`
   smoke.

Until then, guests that reach `HostEngine::table_grow` /
`HostEngine::table_set` see the diagnostic on the trait method's
`Err` arm and can fall back to a table-free lowering. Every CM guest
we ship today (adapter-wasm-cm, wasi-p2 crates) satisfies that
constraint.
