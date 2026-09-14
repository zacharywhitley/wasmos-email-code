# WAMR upstream contribution drafts

Two drafts ready to paste into
`bytecodealliance/wasm-micro-runtime` issues / discussions when
someone from this workspace is ready to engage the upstream
maintainers. Both are byproducts of the WAMR gap-closing work
completed in July 2026.

- Draft 1 is a **bug report** with a one-word patch — ready to file
  as an issue + PR combination.
- Draft 2 is a **discussion pre-flight** — the shape of the change
  needs maintainer buy-in on the ABI question before code lands.

Neither has been filed yet.

---

## Draft 1 — Bug: `table.grow` / `table.fill` with `ref.null func` init writes wrong bit pattern under `WASM_ENABLE_GC == 0`

**Target repository:** `bytecodealliance/wasm-micro-runtime`
**Suggested labels:** `bug`, `interpreter`, `reference-types`
**Ready to file:** yes, including patch.

### Title

`table.grow` / `table.fill` with `ref.null func` init writes
`u64::MAX` instead of `NULL_REF` into new slots under
`WASM_ENABLE_GC == 0`

### Body

Under WAMR's default `WASM_ENABLE_GC == 0` configuration
(`table_elem_type_t = uintptr_t`, `NULL_REF = 0xFFFFFFFF`), the
`WASM_OP_TABLE_GROW` interpreter branch in
`core/iwasm/interpreter/wasm_interp_classic.c` (around line 5867)
sign-extends `POP_I32()` into the `uintptr_t` init slot:

```c
n = POP_I32();
#if WASM_ENABLE_GC == 0
    init_val = POP_I32();     // <-- signed int32 -> uintptr_t = sign extension
#else
    init_val = POP_REF();
#endif
```

`POP_I32()` is defined at the top of the file as:

```c
#define POP_I32() (--frame_sp, *(int32 *)frame_sp)
```

— it returns a **signed** `int32`. Assigning to `table_elem_type_t`
(`uintptr_t`, 64-bit on 64-bit platforms) sign-extends. For the WASM
`ref.null func` sentinel (`0xFFFFFFFF`, which reads as `-1` as
`int32`) that produces:

```
int32 popped:  0xFFFFFFFF          (== -1)
uintptr_t:     0xFFFFFFFFFFFFFFFF  (== u64::MAX, sign-extended)
```

`wasm_enlarge_table` then writes this `u64::MAX` value into every
new slot. When `wasm_table_get_func_inst` later reads it back
(`core/iwasm/common/wasm_runtime_common.c` around line 2135):

```c
table_elem_type_t tbl_elem_val =
    ((table_elem_type_t *)table_inst->elems)[idx];
if (tbl_elem_val == NULL_REF) {   // <-- comparison FAILS
    return NULL;
}
uint32 func_idx = (uint32)tbl_elem_val;   // truncates to 0xFFFFFFFF
bh_assert(func_idx < wasm_module_inst->e->function_count);   // aborts
```

`NULL_REF` is `#define NULL_REF (0xFFFFFFFF)` — the C literal
`0xFFFFFFFF` has type `unsigned int` (32-bit). Comparing
`uintptr_t` (64-bit) to `unsigned int` promotes the RHS via
**zero extension**:

```
LHS:  0xFFFFFFFFFFFFFFFF  (buggy sign-extended value in the slot)
RHS:  0x00000000FFFFFFFF  (zero-extended NULL_REF literal)
        NOT EQUAL
```

The early-return short-circuit is bypassed. `func_idx` truncates
back to `0xFFFFFFFF` = 4294967295, well greater than any real
`function_count`, and the assertion fires in Debug builds
(`BH_DEBUG=1`). In Release builds `bh_assert` compiles to `(void)0`
so the abort disappears but the accessor returns a
`wasm_function_inst_t *` derived from the garbage `func_idx` —
downstream `call_indirect` / `wasm_runtime_call_wasm` will fault on
that pointer.

The sibling `WASM_OP_TABLE_FILL` branch a few lines below has the
same bug — filling a range with `ref.null func` poisons the affected
slots identically.

### Reproducer (C, standalone)

Guest wat:

```wat
(module
  (func $answer (result i32) i32.const 42)
  (table (export "t") 1 2 funcref)
  (elem (i32.const 0) $answer)

  (func (export "grow_null") (result i32)
    ref.null func
    i32.const 1
    table.grow 0))
```

Host code:

```c
wasm_module_inst_t inst = wasm_runtime_instantiate(module, 64*1024, 64*1024, err, sizeof err);
wasm_function_inst_t grow = wasm_runtime_lookup_function(inst, "grow_null");
uint32 args[1] = {0};
wasm_runtime_call_wasm(exec_env, grow, 0, args);
/* Now table has size 2; slot 1 should be the null funcref. */

wasm_table_inst_t tbl_snap;
wasm_runtime_get_export_table_inst(inst, "t", &tbl_snap);
wasm_table_get_func_inst(inst, &tbl_snap, 1);
/*                              ^^^^^^^^^^^^^
 * With BH_DEBUG=1: aborts on `bh_assert(func_idx < function_count)`.
 * Without: returns a pointer into functions[0xFFFFFFFF] — undefined
 *          behaviour on the next dereference.
 */
```

### Proposed patch

`core/iwasm/interpreter/wasm_interp_classic.c` (and mirror change
in `wasm_interp_fast.c` if it shares the pattern):

```diff
   n = POP_I32();
 #if WASM_ENABLE_GC == 0
-    init_val = POP_I32();
+    init_val = (uint32)POP_I32();
 #else
     init_val = POP_REF();
 #endif
```

Same one-word fix in the `WASM_OP_TABLE_FILL` branch a few lines
below.

`(uint32)` on the RHS forces `POP_I32()`'s `int32` return to be
reinterpreted as `unsigned int` before the implicit widening — C
zero-extends unsigned-to-larger-unsigned, so `0xFFFFFFFF` stays
`0x00000000FFFFFFFF` in the `uintptr_t` slot and the
`wasm_table_get_func_inst` short-circuit works as intended.

### Alternative

Widen the macro itself:

```c
#define POP_I32() (--frame_sp, *(uint32 *)frame_sp)
```

That's a bigger audit — every current caller that treats the pop as
signed (arithmetic opcodes, comparisons) would need to explicitly
cast to `int32` themselves. The per-callsite fix is smaller and
localized to the two affected branches.

### Downstream consumer

`tegmentum/wasm-cm` (WasmCM) landed a client-side workaround in its
`HostEngine::table_get` on the WAMR backend (commit `613b2bb`) that
pre-checks the raw slot for both `0xFFFFFFFF` and the buggy
`u64::MAX` patterns and short-circuits to `null`. Once this
upstream patch lands (in whatever wamr-sys version WasmCM pins),
the `u64::MAX` branch of that workaround becomes unreachable and
can be removed. See
`docs/wamr-table-grow-null-init-bug.md` in that repo for the full
downstream analysis.

---

## Draft 2 — Discussion pre-flight: `v128` in native-function signatures via an additive `_v128_raw` registration variant

**Target repository:** `bytecodealliance/wasm-micro-runtime`
**Suggested venue:** `Discussions` (not `Issues`) — this is a
design question, not a bug.
**Suggested labels:** `enhancement`, `embedder-api`, `simd`
**Ready to file:** yes, but hold until someone in the WasmCM
project is ready to engage in the design conversation the
maintainers will want.

### Title

Proposal: additive `wasm_runtime_register_natives_v128_raw` to close
the `/* TODO: a v128 parameter */` in `check_symbol_signature`

### Body

`core/iwasm/common/wasm_native.c::check_symbol_signature` (around
line 100) contains a `/* TODO: a v128 parameter */` comment and
returns `false` for any signature letter that would name v128 —
meaning native-symbol registrations refuse v128 params + results
before they even reach a trampoline.

The absence hasn't attracted a fix presumably because the natural
extension breaks
`wasm_runtime_register_natives_raw`'s ABI:

```c
typedef void (*NativeRawFuncPtr)(WASMExecEnv *, uint64 *args);
```

— one `uint64` per param. v128 needs two. Retrofitting the existing
`_raw` API would touch every embedder.

### Proposal

Add a **parallel** registration variant that uses an ABI variable
enough to carry 128-bit params:

```c
typedef void (*NativeRawV128FuncPtr)(WASMExecEnv *, void *args);

WASM_RUNTIME_API_EXTERN bool
wasm_runtime_register_natives_v128_raw(const char *module_name,
                                       NativeSymbol *native_symbols,
                                       uint32_t n_native_symbols);
```

Where `args` is a `uint8[]` laid out with each param at its natural
alignment (i32/f32 = 4-byte slot, i64/f64/ref = 8-byte slot, v128 =
16-byte slot). The native reads / writes each slot at the offset
derived from a walk of the signature string.

Signature-letter extension: `V` for v128 (validated in
`check_symbol_signature`'s reference-types-guarded branch alongside
`r` for externref). All existing letters keep their meaning.

Existing `wasm_runtime_register_natives_raw` is untouched — the
uniform-u64 ABI stays. Embedders opt in to the new registration
call when they need v128; the old call refuses v128 signatures
just as it does today.

### Downstream consumer

`tegmentum/wasm-cm` (WasmCM) currently refuses v128 at
`hosts/wamr-cm/src/lib.rs::wamr_sig_letter` because
`check_symbol_signature` would reject it downstream anyway. The
crate has externref + funcref native-symbol support (via the `r`
letter and i32-slot funcref respectively — see the trampoline in
`wamr_dispatch_trampoline`) and is ready to consume a v128 letter
if this contribution lands.

### Compounding block worth flagging separately

Even with the signature letter, v128 is unreachable at guest-code
level in the classic + fast interpreters — the
`WASM_OP_SIMD_PREFIX` handler in `wasm_interp_classic.c` is gated
on `WASM_ENABLE_JIT != 0`, and `doc/build_wamr.md` states SIMD is
"only supported in AOT mode x86-64 target". So this proposal
unblocks the *native-symbol* boundary only. Interpreter-side SIMD
opcodes need a separate enhancement (likely a much bigger patch).
Filing this proposal doesn't imply that block is fixed too.

### Alternative approaches considered

- **Break the existing `_raw` ABI to add v128 slot support.**
  Rejected: touches every embedder using the existing API.
- **Wrap v128 in the existing uniform u64 ABI as a "reference to a
  buffer" (an i32 app-address + implicit length).** Rejected: the
  native would have to `wasm_runtime_addr_app_to_native` on every
  v128 arg, forcing a linear-memory allocation for values that are
  fundamentally register-resident.
- **Skip native symbols and route v128 via cross-module CM
  composition instead.** Not applicable — the point of the native-
  symbol path is to let host closures participate in the value
  boundary the guest expects, not to compose modules.

### Open questions for maintainers

1. Is a parallel `_v128_raw` variant the right shape, or is there a
   preference to gate it under a runtime-config-defined
   `WAMR_BUILD_V128_NATIVES` (default off) so the surface stays
   minimal for embedders that don't need it?
2. Should the signature letter be `V` (uppercase, mirrors `I`/`F`
   size widening) or `v` (lowercase, mirrors `i`/`f`)? Either is
   fine downstream; asking for consistency-of-convention.
3. Is the alignment-per-param slot layout worth documenting as
   part of the API contract, or should the marshaling be encoded
   as `struct __attribute__((packed))` with each param at its
   natural offset?
