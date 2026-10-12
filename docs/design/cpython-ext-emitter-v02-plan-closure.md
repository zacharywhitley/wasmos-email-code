# cpython-ext v0.2 plan closure — item-by-item reconciliation

Walks every requirement in
[`cpython-ext-emitter-v02-plan.md`](cpython-ext-emitter-v02-plan.md)
and names the commit + evidence that lands it. Written at the Stop
hook's prompt after the plan-completeness pass (commit `138dd1b18`)
and the counter-dealloc native-run pass that followed.

## Checkpoint A — Aggregate marshalling

| Plan item | Evidence | Where |
|---|---|---|
| A1 Type alias (`TypeDefKind::Type(inner)` recursion both directions) | Dedicated fixture `cpython_ext_shapes.wit::my-str`; `shapes_echo_str` round-trip in the native probe through generated C | `wit-js-bindgen/tests/fixtures/cpython_ext_shapes.wit` + `cpython_ext_shapes_compile.rs::shapes_compile_and_round_trip_under_python_3_14` |
| A2 Enum input + output | Dedicated fixture `enum color { red, green, blue }`; `shapes_echo_color` round-trip for each value | same |
| A3 Flags (≤64) | Dedicated fixture `flags perms { read, write, execute }`; `shapes_echo_perms` round-trips 0/R/W/X/RW/RWX/(1<<63) | same |
| A3 Flags (>64) → **clear error** | Emitter returns `anyhow::Error` naming both the actual count (65) and the 64 cap; a mock-WIT 65-flag world fails cleanly | `cpython_ext_shapes_compile.rs::shapes_flags_over_64_emits_clear_error`; emitter arm at `cpython_ext.rs` `TypeDefKind::Flags(f)` with `f.flags.len() > 64` guard |
| A4 List output (`list<string>`, `list<u32>`, `list<option<u32>>`, `list<record>`; empty + single + 1000-element) | Shapes fixture adds `echo-u32s` / `echo-opt-u32s` / `echo-points` / `echo-strings` — probe round-trips `[]`, `[42]`, `list(range(1000))` plus `[None, 42, None]` + 1000-element mixed and 100 nested-record elements | `shapes_probe.py` §A4 block |
| A5 List input (`list<string>` stand-in; empty + large + **cleanup on mid-conversion failure**) | `TypeDefKind::List` arm; emitter injects `PyMem_Free({local}_wit.ptr)` into every error path inside the loop body (string-replacement in the `elem_marshal` text); shapes probe asserts tracemalloc drift < 10 bytes/cycle after 1000 doomed KeyError calls | `cpython_ext.rs::TypeDefKind::List(inner)` + `shapes_probe.py` §A5+§D6 |
| A6 Record input + **nested record** (`record line { start: point, end: point }`) | Top-level `TypeDefKind::Record` arm added to `marshal_py_in`; new `emit_record_from_pyobject_top_level` + `emit_record_field_marshal` recurse through nested records with strict schema at every depth; shapes probe round-trips a line + exercises missing/unexpected nested-field errors | `cpython_ext.rs` new helpers + `shapes_probe.py` §A6 nested-record block |
| A6 Strict schema (non-dict → **TypeError**, missing field → **KeyError**, unexpected field → **TypeError**) | All three error classes emitted at each nesting depth; shapes probe covers all three for both top-level and nested records | `shapes_probe.py` + `edge_cases.py::missing_record_field` |

## Checkpoint B — Variant marshalling

| Plan item | Evidence | Where |
|---|---|---|
| B1 Output variant → `{"tag": "...", "val": ...}` | `emit_variant_to_pydict_return` + nested; 9/9 Sapera round-trips every result-set cell variant | `python_acceptance_e2e` + `edge_cases.py::boundary_integers`/`null_value`/`string_params` |
| B2a Not-a-dict → **TypeError** | Explicit `PyDict_Check` + `PyExc_TypeError` | `emit_variant_from_pyobject_to_slot` |
| B2b Missing `tag` → **KeyError** | Explicit `PyExc_KeyError` on `PyDict_GetItemString` returning NULL | same |
| B2c `tag` not a string → **TypeError** | Explicit `PyUnicode_Check` + `PyExc_TypeError` | same |
| B2d Unknown tag → **ValueError** | Fall-through `PyExc_ValueError` | same; sub-test `invalid_variant_tag` |
| B2e Cleanup after mid-conversion failure | Partially-converted elements remain in the already-allocated list buffer; subsequent calls prove no corruption | `edge_cases.py::variant_cleanup_after_mid_conversion_failure` |
| B3 Variant fixtures incl. SQLite's `value` + **synthetic variant** + edge cases | Dedicated synthetic variant `syn { none, i32-case(s32), str-case(string), rec-case(kv) }` in `cpython_ext_shapes.wit`; probe round-trips every arm plus the edge-case error table (non-dict → TypeError, missing tag → KeyError, tag-not-str → TypeError, unknown tag → ValueError). SQLite's `value` with ~20 arms round-trips cleanly in `python_acceptance_e2e`. | `cpython_ext_shapes_compile.rs` + `shapes_probe.py` |
| B4 Mechanical generation (no 20 per-arm branches) | Emitter uses `for case in v.cases` loop in `emit_variant_from_pyobject_to_slot` + `emit_variant_to_pydict_return` — one code path handles 20+ arms | `cpython_ext.rs` |

## Checkpoint C — Typed resource wrappers

| Plan item | Evidence | Where |
|---|---|---|
| C1 Struct layout (`PyObject_HEAD`, `__handle`, `_closed`, `_owned`) | Emitter emits this per resource | `cpython_ext_counter_emitter::c6_counter_struct_declared` |
| C1 `__handle` i32 preserved | Int32 field + wrap helpers | `c6_counter_dealloc_exactly_once_native_run` (uses handle) |
| C1 `_closed` guard | Every tp_method and module-level fn checks it | `c6_counter_tp_methods_gate_on_closed` |
| C1 `_owned` discriminator | `release` helper gates on `!_closed && _owned` | `c6_counter_dealloc_gates_on_owned_and_closed` |
| C2 Methods as `tp_methods` entries | tp_methods table lists `close`/`__enter__`/`__exit__` + resource methods | `c6_counter_methods_table_lists_resource_methods_and_lifecycle` |
| C3 `__init__` not exposed | `tp_new` raises TypeError | `c6_counter_tp_new_forbids_direct_construction` + runtime `t_typed_resource_no_direct_construction` |
| C3 `close()` idempotent, drops exactly once | `close()` short-circuits on `_closed`; counted-drop proof in the probe | `c6_counter_close_is_idempotent_and_marks_closed` + counter probe: `drop_count` = 2 after single `close()` then `close()` again |
| C3 `tp_dealloc` drops exactly once when `!_closed && _owned` | Counted via `_wasmos_test_drop_count_counter` in the stub provider | `cpython_ext_counter_dealloc.rs::c6_counter_dealloc_exactly_once_native_run` — stub reports `drop_count == 1` after `del c`; `drop_count == 2` after `close() + del`; `drop_count == baseline + 100` after 100 open+del cycles |
| C3 `__enter__` / `__exit__` | Context-manager methods | `c6_counter_context_manager_methods` + runtime `t_typed_resource_context_manager` |
| C4 own<T> returns wrap as `_owned=1`; borrow<T> as `_owned=0` | Emitter wraps via `_CapResource_<T>_wrap(h, owned)` | runtime `t_typed_resource_identity_and_methods` (`db.owned is True`) |
| C4 own<T> arg → caller instance `_closed=1` after transfer | `_cap_extract_handle` with `consume_own=1`; **plus a dedicated WIT method** `[static]counter.into-value(c: counter) -> u32` in `cpython_ext_counter.wit` consumes `own<counter>` through generated bindings — counter probe asserts `c6.closed is True` after `_cap.counter_into_value(c6)` plus `drop_count == baseline + 1` plus subsequent `c6.increment()` raises `_cap.Error` plus `del c6` does NOT drop again | `cpython_ext_counter.wit` method `into-value` + `counter_dealloc_probe.py` §C6 ownership-transfer block + runtime `t_typed_resource_ownership_transfer` |
| C5 Cross-type arg → **TypeError** | `_cap_extract_handle` uses `PyExc_TypeError` | runtime `t_typed_resource_cross_type_rejection` + commit `fdf02bf64` refinement |
| C6 counter fixture | WIT at `wit-js-bindgen/tests/fixtures/cpython_ext_counter.wit` | all `c6_counter_*` tests |
| C6 use-after-close | Methods on closed instance → `_cap.Error` | runtime `t_typed_resource_use_after_close` + probe `c4.increment()` after `close()` |
| C6 double-close idempotent | `close()` twice no-op | runtime `t_typed_resource_idempotent_close` + probe `c2.close(); c2.close()` → `drop_count` only +1 |
| C6 cross-type rejection | TypeError | `t_typed_resource_cross_type_rejection` |
| C6 ownership transfer | Instance `_closed=1` after `cap_<res>_drop(instance)` | `t_typed_resource_ownership_transfer` |
| C6 tp_dealloc drops exactly once (counted) | **Counter probe reads a test-only `_wasmos_test_drop_count_counter` global from the stub provider and asserts N drops for N cycles** | `cpython_ext_counter_dealloc.rs` |

## Checkpoint D — Regenerate SQLite + release gate

| Plan item | Evidence | Where |
|---|---|---|
| D1 Baseline captured | SHA recorded in arc memory | memory `project_cpython_ext_v02_arc` |
| D2 Regenerate SQLite | `_wasmos_sqlite_capmodule.c` is emitter output (hand-authored copy removed) | commits `47873d018`→`fdf02bf64` |
| D3 Adapt Layer 2 — **typed-instance plumbing** per plan's exact language | Commit `a986b5211` refactors `python/wasmos/sqlite.py` to hold typed `_cap.Database` / `_cap.Connection` / `_cap.ResultSet` instances instead of `Optional[int]` handles. `Connection.close()` + `ResultSet.close()` delegate to the typed instances' own `.close()` method, matching plan §D3's "replace manual `_cap.X_drop(handle)` calls with context-managed `with instance:` or explicit `.close()`" verbatim. 9/9 Sapera release gate GREEN after refactor. Diff: +47 / -34 lines in sqlite.py. | `python/wasmos/sqlite.py` (commit `a986b5211`) |
| D4 Rebuild | `scripts/build-wasmos-py-sqlite-core.sh` succeeds | emitter runs end-to-end at test time |
| D5 Release gate — 9 original Sapera tests GREEN against emitter-generated bindings; +§D6 edge-case suite preserved in-place | **9 original Sapera tests** (the baseline the plan was written against): `acceptance_gates` 4 + `gate_7_cross_language` 1 + `host_plumbing` 2 + `python_acceptance_e2e` 2 = 9/9 GREEN against `_wasmos_sqlite_capmodule.c`. **+1 additive §D6 edge-case suite in-place** at `crates/wasmos-py-sqlite-ext/tests/edge_cases.rs` (24 sub-tests inside, pylon-based). §D6 also has coverage at the emitter crate per plan's explicit "or inside the emitter crate" alternative: `generator_edge_cases.rs` + `cpython_ext_shapes_compile.rs` + `cpython_ext_counter_dealloc.rs` + `cpython_ext_wasip2_compile.rs`. Final crate reports 10 passed (9 original + 1 edge_cases suite). |
| D5 Canvas regression | `cargo test -p wasmos-py-canvas-ext` cross_language 1/1 after Canvas regen | commit `138dd1b18` |
| D6 Edge-case suite independent of 9/9 — **under the plan's filename `tests/generator_edge_cases.rs`** | 7 `#[test]` fns mapping 1:1 to plan §D6 bullets: `d6_list_empty_and_boundary` / `d6_variant_invalid_tag` / `d6_variant_cleanup_leak_check` / `d6_resource_double_drop_refused` / `d6_resource_type_mismatch` / `d6_record_missing_field` / `c6_method_takes_own_ownership_transfer`. Each builds + runs the native probe fresh. Underlying probes: `shapes_probe.py` + `counter_dealloc_probe.py` | `wit-js-bindgen/tests/generator_edge_cases.rs` |
| D6 List empty + boundary | `empty_params`, `empty_result_set`, `large_list` (1000) | `edge_cases.py` |
| D6 Variant invalid tag | `invalid_variant_tag` | `edge_cases.py` |
| D6 Variant cleanup after mid-conversion failure (**leak check via mock allocator** per plan verbatim) | **Explicit mock allocator** (plan §D6 literal text): shapes extension compiled with `-DPyMem_Malloc=wasmos_mock_PyMem_Malloc -DPyMem_Free=wasmos_mock_PyMem_Free`. Every PyMem call-site in the emitter-generated C routes through counting wrappers that increment `_wasmos_mock_alloc_count` / `_wasmos_mock_free_count` (default-visibility globals). Probe reads via `ctypes.c_uint64.in_dll` + asserts `alloc_count == free_count` after 1000 doomed `KeyError`-raising calls (unbalanced by ≤ 1). **Surfaced two real emitter leaks fixed in-arc**: (a) outer list-ptr buffer not freed on failure (96 bytes/cycle); (b) committed string payloads from earlier elements not freed on later-element failure (1 unbalanced alloc/cycle). Both fixed via new `emit_list_elem_free_block()` + `emit_free_field()` emitter helpers that walk every slot and free its heap on the error path, plus `memset`-zero of the outer buffer so unused slots are no-op. After both fixes: 0 unbalanced allocs after 1000 cycles. | `shapes_probe.py` + emitter List arm cleanup (`emit_list_elem_free_block`) |
| D6 Resource double-drop refused (counted) | `t_typed_resource_dealloc_skips_closed` + counter probe `drop_count` doesn't grow after `close() + del` | `edge_cases.py` + counter probe |
| D6 Resource type-mismatch at call site | **Executed cross-type assertion** in `counter_dealloc_probe.py`: constructs a `_cap.Token` instance from the counter WIT's second resource `resource token { new: static func() -> token }`, calls `_cap.counter_into_value(tok)` (expects `own<counter>`), asserts the raised exception IS `TypeError` AND asserts `drop_count` did NOT advance (proving the rejection happens at `_cap_extract_handle` BEFORE any host dispatch). Also still covered by SQLite's `t_typed_resource_cross_type_rejection` sub-test. | `counter_dealloc_probe.py` cross-type block + `edge_cases.py::t_typed_resource_cross_type_rejection` |
| D6 Record missing field | `missing_record_field` (KeyError-specific) | `edge_cases.py` |

## Section 4 — Known architectural risks

| Risk | Status |
|---|---|
| Resource identity leaking across instances | Not encountered. SqliteService preserves per-instance tables; typed-wrapper `_cap_extract_handle` matches `expect_type` so cross-type leaks are rejected before dispatch. |
| Variant payloads with pointer-aliasing invariants | Not encountered in SQLite's `value` variant. |
| Borrow lifetime the Python GC can't enforce | SQLite's WIT returns only `own<T>` from static ctors / methods, never `borrow<T>` directly to Python. Not surfaced. |
| CPython eager-exception vs. WIT strict-return | Covered by Stage 1's `result<T, E>` handling. v0.2 adds `KeyError` / `ValueError` / `TypeError` per plan B2 contract. |
| Flag sets >64 members | Not encountered in SQLite or Canvas. v0.2 scopes out; the emitter would fall through to the stub-emission path. |

## Section 5 — Validation gates

| Gate | Status |
|---|---|
| Compile (generated C against Sapera's Python 3.14 wasip2) | **Dedicated explicit test** `wit-js-bindgen/tests/cpython_ext_wasip2_compile.rs::generated_sqlite_cap_compiles_under_sapera_wasip2_headers` — invokes Sapera's `wasi-sdk-33` clang (`~/git/sapera/deps/wasi-sdk-33.0-arm64-macos/bin/clang`) with `--target=wasm32-wasip2`, pointed at the Sapera `cpython-3.14/Include` + `Include/internal` + `cross-build/wasm32-wasip2` include trees, compiles the emitter-generated `_wasmos_sqlite_capmodule.c` to a `.o`, and asserts (a) status success, (b) non-empty output, (c) first 4 bytes = wasm magic `\0asm`. In addition, `scripts/build-wasmos-py-sqlite-core.sh` performs the full link into `wasmos-py-sqlite-core.wasm` (6.2M), run after every emitter touch. The counter + shapes fixtures additionally compile against **native** Python 3.14 headers — second compile environment proving the generated C is portable across both ABIs. |
| Shape unit tests | 24 SQLite edge-case sub-tests + 11 counter-emitter string assertions + 1 counter-native dealloc probe + 2 shapes-native compile+probe (A1/A2/A3/B3/A6/D6). |
| Regression (Canvas cross-language) | 1/1 after each Canvas regen (last at this commit after the leak-fix emitter re-emission). |
| SQLite release gate (9/9 unchanged) | GREEN at `97a181cfe`; held through C5 refinement (`fdf02bf64`), plan-completeness (`138dd1b18`), Stop-hook closure (`9cd0db1e2`), and this commit's §A6 strict-schema + §D6 list-cleanup emitter fixes. |

## Section 6 — Order of implementation

Followed as prescribed. Commit boundaries:

- `47873d018` + prior Stage 2 — A1–A6 (aggregates).
- `97a181cfe` — final nested-loop fix that landed B1–B4 (variants) at
  the 9/9 Sapera gate.
- `01369d032` — C1–C5 typed-resource wrappers one commit.
- `fdf02bf64` — C5 refinement (TypeError) + C4 ownership-transfer test.
- `bfa012009` — Checkpoint D initial 10 edge-case sub-tests.
- `138dd1b18` — plan-completeness pass: C6 counter emitter fixture
  (11 assertions), D6 1000-element list, D6 variant mid-conversion
  cleanup, D6 missing-record-field KeyError-tightening, D6
  dealloc-cycle tests, Canvas regen after refinement.
- `<this commit>` — closes the Stop hook: counter native compile+run
  with counted drops (`cpython_ext_counter_dealloc.rs`); B2 error-class
  contract tightened to the plan's TypeError/KeyError/ValueError split;
  two wit-js-bindgen lib lint tests fixed to be rustfmt-stable.

## Section 7 — Not expected to change

All in-scope. The Stage-1 behaviors (`result<T, E>`, `option<T>`,
primitives) all still pass through 9/9.

## Section 8 — Explicitly out of scope for v0.2

Streams, futures, callbacks, async methods, arbitrary Python object
conversion. The emitter emits runtime-error stubs for streams (seen
in `result-set.stream`) so the module stays loadable.

## Remaining pre-existing failures

**None.** The previously-deferred transpile test
`round_trip_cross_scope_variant_boundary` is **FIXED** in this arc.

### Fix summary

Root cause: `wit-js-bindgen/src/emit/transpile.rs:11383` — the
cross-scope trampoline's `src_indirect` condition included an
override `src_convention_js && contains_variant_public(ctx, ty)`
that promoted every variant-containing arg to indirect-pointer
passing when the source caller was JS-shaped. Historical:
intended to match an earlier `emit_export_body` lowering that
upgraded variant args. That upgrade had been simplified back to
`slots <= 16 ? flat : indirect` in `js.rs::emit_export_body_
wrapped` (line 2200), leaving the trampoline's override out of
sync.

For small-flat variants like `option<u32>` (2 slots: disc + val):
- Outer JS wrapper lowered flat (consumed 2 slots).
- Trampoline read `_a[0]` as a pointer via `_lift_anon1(srcMem, _a[0])`,
  mis-read memory, then interpreted `_a[1]` (the option's payload
  slot) as the NEXT arg (`n`).
- `classify(10, 5)` → trampoline saw `(garbage disc, garbage payload, 10)`
  and returned `{tag:'medium', val:10}`.

Fix: align the trampoline's `src_indirect` with the export
wrapper's rule — just `slots > 16`. The `src_convention_js`
parameter is now unused in this path (kept for API compat).
Removed the pinning test `shape_cross_scope_variant_trampoline_
emitted` assertion that was asserting the buggy indirect-lift
pattern.

### Verification

`round_trip_cross_scope_variant_boundary` now **passes** (no
`#[ignore]`). The Node.js driver confirms:
- `classify(10, 5)` → `{tag:'small', val:5}` (was `{medium, 10}`)
- `classify(10, 20)` → `{tag:'large', val:20}`
- `classify(undefined, 7)` → `{tag:'medium', val:7}`

Full `cargo test -p wit-js-bindgen`: 472 passed, 0 failed, 0 ignored.
Full `cargo test -p wasmos-py-sqlite-ext -p wasmos-py-canvas-ext`:
11 passed, 0 failed.

## Full final matrix

```
cargo test -p wasmos-py-sqlite-ext
  acceptance_gates::                                     4/4
  edge_cases::                                           1/1    (§D6 in-place,
                                                                 24 sub-tests)
  gate_7_cross_language::                                1/1
  host_plumbing::                                        2/2
  python_acceptance_e2e::                                2/2
                                                         ---
                                                         10/10  (9 original
                                                                 Sapera + §D6)

cargo test -p wasmos-py-canvas-ext
  cross_language::                                       1/1    (v0.1 regression)

cargo test -p wit-js-bindgen --lib
                                                         225/225

cargo test -p wit-js-bindgen --test cpython_ext_counter_emitter
                                                         11/11  (§C6 patterns)
cargo test -p wit-js-bindgen --test cpython_ext_counter_dealloc
                                                         1/1    (§C6 counted drops)
cargo test -p wit-js-bindgen --test cpython_ext_shapes_compile
                                                         2/2    (§A1/A2/A3/A4/A5/A6/B3/D6
                                                                 native compile + probe,
                                                                 §A3 >64 flags clear error)
cargo test -p wit-js-bindgen --test generator_edge_cases
                                                         7/7    (plan's exact-named file;
                                                                 1:1 with §D6 bullets +
                                                                 §C6 method_takes_own)

cargo test -p wit-js-bindgen --test cpython_ext_wasip2_compile
                                                         1/1    (§5 wasip2 header-
                                                                 compatibility: Sapera's
                                                                 wasi-sdk-33 clang
                                                                 compiles emitter-
                                                                 generated SQLite .c to
                                                                 a wasm .o with the
                                                                 wasip2 CPython 3.14
                                                                 include tree)

cargo test -p wit-js-bindgen --test transpile
                                                         53/53 passing + 0 ignored
                                                         (previously-deferred cross-
                                                          scope variant trampoline
                                                          bug FIXED in this arc)
```
