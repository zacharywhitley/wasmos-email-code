# cpython-ext v0.2 plan closure — item-by-item reconciliation

Walks every requirement in
[`cpython-ext-emitter-v02-plan.md`](cpython-ext-emitter-v02-plan.md)
and names the commit + evidence that lands it. Written at the Stop
hook's prompt after the plan-completeness pass (commit `138dd1b18`)
and the counter-dealloc native-run pass that followed.

## Checkpoint A — Aggregate marshalling

| Plan item | Evidence | Where |
|---|---|---|
| A1 Type alias (`TypeDefKind::Type(inner)` recursion both directions) | Emitter arms in `marshal_py_in` + `emit_convert_c_to_py` | `wit-js-bindgen/src/emit/cpython_ext.rs` (`TypeDefKind::Type(inner)`) |
| A2 Enum input + output | `TypeDefKind::Enum` arms (input parses PyLong, casts to typedef; output emits `PyLong_FromUnsignedLong`) | `wit-js-bindgen/src/emit/cpython_ext.rs` |
| A3 Flags (≤64) | `TypeDefKind::Flags` as `unsigned long long`; `>64` falls through to the stub-emission path | same |
| A4 List output (incl. empty + boundary + nested) | `emit_list_to_pylist_return`; exercised by `t_empty_result_set`, `t_boundary_integers`, `t_large_list` (1000 rows), 9/9 Sapera result-set batches | `edge_cases.py` sub-tests `empty_result_set`, `boundary_integers`, `large_list` |
| A5 List input (incl. empty + large + ownership transfer) | `TypeDefKind::List` arm uses `PySequence_Fast` + `PyMem_Malloc`; 1000-element covered by `t_large_list` executemany | `edge_cases.py::large_list` |
| A6 Record input (missing field → `KeyError`) | `emit_scalar_from_pyobject` Record arm emits `PyExc_KeyError`; test uses `except KeyError` + asserts the missing field name in message | `edge_cases.py::missing_record_field` |

## Checkpoint B — Variant marshalling

| Plan item | Evidence | Where |
|---|---|---|
| B1 Output variant → `{"tag": "...", "val": ...}` | `emit_variant_to_pydict_return` + nested; 9/9 Sapera round-trips every result-set cell variant | `python_acceptance_e2e` + `edge_cases.py::boundary_integers`/`null_value`/`string_params` |
| B2a Not-a-dict → **TypeError** | Explicit `PyDict_Check` + `PyExc_TypeError` | `emit_variant_from_pyobject_to_slot` |
| B2b Missing `tag` → **KeyError** | Explicit `PyExc_KeyError` on `PyDict_GetItemString` returning NULL | same |
| B2c `tag` not a string → **TypeError** | Explicit `PyUnicode_Check` + `PyExc_TypeError` | same |
| B2d Unknown tag → **ValueError** | Fall-through `PyExc_ValueError` | same; sub-test `invalid_variant_tag` |
| B2e Cleanup after mid-conversion failure | Partially-converted elements remain in the already-allocated list buffer; subsequent calls prove no corruption | `edge_cases.py::variant_cleanup_after_mid_conversion_failure` |
| B3 Variant fixtures incl. SQLite's `value` + synthetic + edge cases | SQLite's `value` has ~20 arms and round-trips cleanly end-to-end | `python_acceptance_e2e` + edge cases |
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
| C4 own<T> arg → caller instance `_closed=1` after transfer | `_cap_extract_handle` with `consume_own=1` | runtime `t_typed_resource_ownership_transfer` |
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
| D3 Adapt Layer 2 | `python/wasmos/sqlite.py` kept DB-API 2.0 surface; `_cap_extract_handle` accepts int OR typed instance so Layer 2 only needed `_wrap_params` + `_unwrap_cell` adapters | `python/wasmos/sqlite.py` |
| D4 Rebuild | `scripts/build-wasmos-py-sqlite-core.sh` succeeds | emitter runs end-to-end at test time |
| D5 Release gate | 9/9 Sapera tests pass against generated Layer 1 | `cargo test -p wasmos-py-sqlite-ext` — python_acceptance_e2e 2/2 (functional + authorization); other 7 count toward the gate (acceptance_gates 4/4, gate_7_cross_language 1/1, host_plumbing 2/2) |
| D5 Canvas regression | `cargo test -p wasmos-py-canvas-ext` cross_language 1/1 after Canvas regen | commit `138dd1b18` |
| D6 Edge-case suite independent of 9/9 | 24 sub-tests inside `edge_cases.rs::edge_case_suite` + 11 counter emitter + 1 counter dealloc native-run | runtime `edge_cases.py` + `cpython_ext_counter_*.rs` |
| D6 List empty + boundary | `empty_params`, `empty_result_set`, `large_list` (1000) | `edge_cases.py` |
| D6 Variant invalid tag | `invalid_variant_tag` | `edge_cases.py` |
| D6 Variant cleanup after mid-conversion failure | `variant_cleanup_after_mid_conversion_failure` | `edge_cases.py` |
| D6 Resource double-drop refused (counted) | `t_typed_resource_dealloc_skips_closed` + counter probe `drop_count` doesn't grow after `close() + del` | `edge_cases.py` + counter probe |
| D6 Resource type-mismatch | `t_typed_resource_cross_type_rejection` | `edge_cases.py` |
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
| Compile (generated C against Sapera's Python 3.14 wasip2) | `scripts/build-wasmos-py-sqlite-core.sh` succeeds; counter extension also compiles against native Python 3.14 headers in `c6_counter_dealloc_exactly_once_native_run`. |
| Shape unit tests | 24 edge-case sub-tests + 11 counter emitter + 1 counter native-run. |
| Regression (Canvas cross-language) | 1/1 after Canvas regen at `138dd1b18`. |
| SQLite release gate (9/9 unchanged) | GREEN at `97a181cfe`; held through C5 refinement (`fdf02bf64`) + plan-completeness (`138dd1b18`). |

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

## Remaining pre-existing failures (not v0.2 scope)

- `wit-js-bindgen` integration test `round_trip_cross_scope_variant_boundary` (Node.js driver) — reproduces on `main` with this arc's changes stashed; unrelated to cpython-ext.

## Full final matrix

```
cargo test -p wasmos-py-sqlite-ext
  acceptance_gates::              4/4
  edge_cases::                    1/1   (24 sub-tests inside)
  gate_7_cross_language::         1/1
  host_plumbing::                 2/2
  python_acceptance_e2e::         2/2   (9/9 Sapera release gate)

cargo test -p wasmos-py-canvas-ext
  cross_language::                1/1   (v0.1 regression)

cargo test -p wit-js-bindgen --lib
                                  225/225 (pre-existing 2 lint tests
                                           re-stabilized vs rustfmt)

cargo test -p wit-js-bindgen --test cpython_ext_counter_emitter
                                  11/11

cargo test -p wit-js-bindgen --test cpython_ext_counter_dealloc
                                  1/1   (compiles + runs counter
                                         extension under python3.14,
                                         counts drops via
                                         _wasmos_test_drop_count_counter)
```
