# WAMR upstream bug: `table.grow` with `ref.null func` init writes wrong bit pattern

**Status:** Root-caused. Client-side workaround landed in
`hosts/wamr-cm/src/lib.rs::HostEngine::table_get`. Upstream bug report
not yet filed against `bytecodealliance/wasm-micro-runtime`.

**Reproduced against:** wamr-sys tag `v1.1.0` (bundled at
`~/.cargo/git/checkouts/wamr-rust-sdk-*/b03ec60/crates/wamr-sys/`).
Behaviour verified unchanged on WAMR `main` (July 2026 fetch) — the
buggy code paths are identical.

## Symptom

After a host- or guest-invoked `table.grow $t 1 (ref.null func)`,
calling `wasm_table_get_func_inst` on the freshly-grown slot aborts
with:

```
ASSERTION FAILED: func_idx < wasm_module_inst->e->function_count,
  at core/iwasm/common/wasm_runtime_common.c, line 2147
```

in Debug builds (`CMAKE_BUILD_TYPE=Debug` → `BH_DEBUG=1`). In Release
builds `bh_assert` compiles to `(void)0` so the abort disappears but
the underlying slot value is still corrupted — the accessor returns a
`wasm_function_inst_t *` derived from a garbage `func_idx`, which
downstream `call_indirect` / `wasm_runtime_call_wasm` invocations will
fault on.

## Root cause

Under WAMR's default `WASM_ENABLE_GC == 0` configuration (`table_elem_type_t
= uintptr_t`, `NULL_REF = 0xFFFFFFFF`), the `WASM_OP_TABLE_GROW`
interpreter branch in
`core/iwasm/interpreter/wasm_interp_classic.c` (~line 5852):

```c
case WASM_OP_TABLE_GROW:
{
    WASMTableInstance *tbl_inst;
    uint32 tbl_idx, n, orig_tbl_sz;
    table_elem_type_t init_val;
    ...
    n = POP_I32();
#if WASM_ENABLE_GC == 0
    init_val = POP_I32();                    // <-- BUG SITE
#else
    init_val = POP_REF();
#endif
    if (!wasm_enlarge_table(module, tbl_idx, n, init_val)) { ... }
}
```

`POP_I32()` is defined at the top of the file:

```c
#define POP_I32() (--frame_sp, *(int32 *)frame_sp)
```

— it returns a **signed** `int32`. The subsequent implicit assignment
`init_val = POP_I32()` promotes `int32` to `uintptr_t` (`uint64_t` on
64-bit platforms) via **sign extension**. For the WASM `ref.null func`
sentinel (`0xFFFFFFFF`, which reads as `-1` as int32) that produces:

```
int32 popped:  0xFFFFFFFF       (== -1)
uintptr_t:     0xFFFFFFFFFFFFFFFF (== u64::MAX)  // sign-extended
```

`wasm_enlarge_table` then writes this `u64::MAX` value into every
new slot. When `wasm_table_get_func_inst` later reads it back
(`core/iwasm/common/wasm_runtime_common.c` ~line 2135):

```c
table_elem_type_t tbl_elem_val =
    ((table_elem_type_t *)table_inst->elems)[idx];
if (tbl_elem_val == NULL_REF) {          // <-- comparison FAILS
    return NULL;
}
uint32 func_idx = (uint32)tbl_elem_val;   // truncates to 0xFFFFFFFF
bh_assert(func_idx < wasm_module_inst->e->function_count);  // aborts
```

`NULL_REF` is a plain `#define NULL_REF (0xFFFFFFFF)` — the C literal
`0xFFFFFFFF` has type `unsigned int` (32-bit). Comparing `uintptr_t`
(64-bit) to `unsigned int` promotes the RHS via **zero extension**:

```
LHS:  0xFFFFFFFFFFFFFFFF  (buggy sign-extended value in the slot)
RHS:  0x00000000FFFFFFFF  (zero-extended NULL_REF literal)
       -->  NOT EQUAL
```

The early-return short-circuit is bypassed. `func_idx` truncates back
to `0xFFFFFFFF` = 4294967295, which is far greater than any real
`function_count`, and the assertion fires.

The sibling `WASM_OP_TABLE_FILL` branch has the same bug (also uses
`POP_I32()` under `WASM_ENABLE_GC == 0`) — fill'ing a range with
`ref.null func` also poisons the affected slots.

## Suggested upstream fix

Cast `POP_I32()`'s return to `uint32` before the assignment so C
zero-extends instead of sign-extends:

```c
#if WASM_ENABLE_GC == 0
    init_val = (uint32)POP_I32();
#else
    init_val = POP_REF();
#endif
```

Same one-word fix in the `WASM_OP_TABLE_FILL` branch a few lines below.
Both are localized changes in `wasm_interp_classic.c` (and mirror
changes in `wasm_interp_fast.c` if that interpreter shares the
pattern — needs a look).

An alternative that avoids the per-callsite cast is to widen the macro:
`#define POP_I32() (--frame_sp, *(uint32 *)frame_sp)`. That's a bigger
audit — every current caller that treats the pop as signed (arithmetic
opcodes, comparisons) would need to explicitly cast to `int32`
themselves. The per-callsite fix is smaller.

The public `wasm_runtime_common.c::wasm_table_get_func_inst` short-
circuit comparison is technically correct given the spec — the value
in the slot really should be `0x00000000FFFFFFFF`, and the buggy value
comes from the opcode side. So the fix belongs at the opcode, not at
the accessor.

## Downstream workaround (this repo)

`HostEngine::table_get` on the WAMR backend now pre-checks the raw
slot value before calling WAMR's accessor. If the slot contains either
the spec-correct `0xFFFFFFFF` NULL_REF pattern **or** the buggy
`u64::MAX` sign-extended form, we short-circuit to
`Value::FuncRef(None)`. The workaround is one small SAFETY-annotated
block at the top of the `WASM_FUNCREF` arm in `HostEngine::table_get`;
see the comment there for the direct pointer to this document.

Once upstream lands the cast (in some future wamr-sys version this
repo pins), the workaround becomes redundant — the `raw == u64::MAX`
branch becomes unreachable and can be removed. Until then it's safety
net for both the assertion abort (Debug) and the silent memory
corruption (Release).

## Reproducer

Guest wat:

```wat
(module
  (func $answer (result i32) i32.const 42)
  (table (export "t") 1 2 funcref)
  (elem (i32.const 0) $answer)

  ;; ADR-016 grow proxy — pushes ref.null func then delta.
  (func (export "__wasmcm_proxy__table_grow__t") (param i32 i32) (result i32)
    ref.null func
    local.get 0
    table.grow 0))
```

Host code (Rust, `wasmcm-cm-host-wamr` at commit 61c3efe or later):

```rust
let engine = WamrEngine::new();
let module = engine.compile(&bytes).unwrap();
let inst = engine.instantiate(module, &[]).unwrap();
let tbl = engine.instance_export_table(inst, "t").unwrap().unwrap();
// Grow via the proxy — succeeds.
engine.table_grow(tbl, 1, Value::FuncRef(None)).unwrap();
// Read back — aborts on Debug wamr-sys builds without the workaround.
engine.table_get(tbl, 1);
```

Pre-workaround the second `table_get` reliably aborts with the
line-2147 assertion. Post-workaround it returns `Value::FuncRef(None)`
as intended.

Comparable minimal C reproducer (no host wrapper) — should also fire
against a from-source WAMR build with `-DBH_DEBUG=1`:

```c
wasm_module_inst_t inst = wasm_runtime_instantiate(...);
wasm_function_inst_t grow_proxy =
    wasm_runtime_lookup_function(inst, "__wasmcm_proxy__table_grow__t");
uint32 args[2] = {1, 0xFFFFFFFF};  // delta=1, init=null sentinel (unused)
wasm_runtime_call_wasm(exec_env, grow_proxy, 2, args);
wasm_table_inst_t tbl_snap;
wasm_runtime_get_export_table_inst(inst, "t", &tbl_snap);
wasm_table_get_func_inst(inst, &tbl_snap, 1);   // <-- aborts here
```
