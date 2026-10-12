# cpython-ext emitter v0.2 — implementation plan

Status: authorized continuation arc 2026-10-12.
Stage 1 landed at `c53045a5c`. v0.2 not closed.

Companion to:
- `docs/design/two-layer-platform-interface.md` — architectural
  contract.
- `wit-js-bindgen/src/emit/cpython_ext.rs` — emitter source;
  Stage 1 ends here.
- `project_cpython_ext_v02_arc` memory — terse authorization + status.

## 1. Scope and release gate

**Objective.** Complete `wit-js-bindgen --role cpython-ext` v0.2
and pass the existing 9/9 Sapera SQLite acceptance suite using
generated bindings.

**Release gate.** `cargo test -p wasmos-py-sqlite-ext` prints
`9 passed; 0 failed` with:

- The Layer 1 C extension produced by this emitter, not the current
  hand-authored source.
- The 9 test files **unchanged**. Layer 2 (`wasmos.sqlite`) may be
  adapted only where the generated Layer 1 shape legitimately
  differs from the hand-authored one.

**Non-release gates (also must stay green).**

- Canvas cross-language test continues to pass (v0.1 regression).
- Per-shape unit coverage lands with each checkpoint, independent
  of SQLite — the user's second constraint, "don't mistake 9/9
  green for complete generator correctness."

**Explicitly out of scope.** Futures, streams, callbacks,
arbitrary Python object conversion, non-SQLite WIT shapes the
emitter does not need.

## 2. Shape audit — what SQLite's WIT actually uses

Walk the type closure of `wasmos:sqlite/session@1.0.0` + its `use`
dependency on `wasmos:data/types@1.0.0` + `wasmos:data/result-set@1.0.0`.

| Shape | Where it appears | Direction | Status |
|---|---|---|---|
| primitives (int/float/bool/string) | everywhere | both | Stage 1 |
| `own<T>` / `borrow<T>` | all resource methods | both | Stage 1 |
| `result<T, E>` | every fallible method | return | Stage 1 |
| `option<T>` | `execution-result.last-insert-id`, `batch.option<row-id>`, `result-set.next-batch` returns `option<batch>` | return | Stage 1 |
| record (simple) | `execution-result` | return | Stage 1 |
| **`TypeDefKind::Type` alias** | `wasmos:data/types.{database-error, schema, value}` re-exported via `wasmos:sqlite/session.use` | both | **v0.2** |
| **`list<T>` output** | `batch.columns: list<column-data>`, `column-data.values: list<option<value>>`, `schema.columns: list<column>` | return | **v0.2** |
| **`list<T>` input** | `connection.execute(sql, parameters: list<value>)` | arg | **v0.2** |
| **record input** | currently none in SQLite, but `wasmos:data/types.decimal-value` and date/time records appear inside `value` variant arms — effectively "nested record" marshalling | both | **v0.2** |
| **variant** | `wasmos:data/types.value` with ~20 arms (null, bool, s8-s64, u8-u64, f32-f64, decimal, string, bytes, date, time, timestamp, timestamp-tz, uuid) | both | **v0.2** |
| **enum** | `wasmos:data/types.data-type`, `error-category`, `wasmos:sqlite/session.transaction-mode` | both | **v0.2** |
| **flags** | not used in SQLite, but required by the user's v0.2 scope list | both | **v0.2** |
| **typed resource wrappers** | database, connection, statement, transaction, result-set | python surface | **v0.2** |
| `list<u8>` (bytes) | inside `value` variant's `bytes` arm | both | **v0.2** |

## 3. Checkpoint plan

Each checkpoint is a self-contained slice with its own fixture +
tests + commit. Order chosen so the earliest unblocks dependencies
of the later ones.

### Checkpoint A — Aggregate marshalling (type aliases, enums, flags, lists, records-input)

Enables the remaining non-variant shapes. Easiest first.

**A1. Type alias (`TypeDefKind::Type(inner)`).**
Rust: in both `emit_convert_c_to_py` and `marshal_py_in`, add a
`TypeDefKind::Type(inner)` arm that recurses on `inner`. The C
layer sees the alias as the aliased type; the emitter follows
the pointer and generates the same code it would for the inner
type.
Fixture: a tiny WIT with `type foo = string; interface iface {
echo: func(x: foo) -> foo; }`. Verify generated C compiles.

**A2. Enum.**
Already in Stage 1 for output (emitted as `unsigned long`). Add
input: parse a Python int as `unsigned long`, cast to the enum's
C typedef (`<prefix>_<name>_t`). Validate round-trip.
Fixture: `enum color { red, green, blue }` + a `func(color) ->
color` echo.

**A3. Flags.**
wit-bindgen-c emits flags as a bitfield typedef. For small flag
sets (<=8 flags), it's `uint8_t`; up to 64, `uint64_t`; wider
sets use a bitfield struct. For v0.2 scope, emit code for the
`uint8_t`/`uint64_t` cases only; raise a clear error for the
wider struct case (flags with >64 members).
Fixture: `flags perms { read, write, execute }` + echo.

**A4. List output.**
C type: `<prefix>_list_<T>_t { ptr, len }`. Build a `PyList` and
convert each element via the same `emit_convert_c_to_py_as_pyobject`
helper Stage 1 introduced. After conversion, call the type's
`_free` helper to release the WIT-side heap allocation.
Fixture: `list<string>`, `list<u32>`, `list<option<u32>>`, and
`list<record { x: u32, y: u32 }>`. Edge cases: empty list,
single element, 1000 elements.

**A5. List input.**
Reverse: parse a `PyObject` as a sequence via `PySequence_Fast`;
heap-allocate a `<prefix>_list_<T>_t` with `PyMem_Malloc`, convert
each element, hand it to the WIT call. **Free semantics:** the
wit-bindgen-c method takes ownership (frees on its side); the
emitter does not call `_free` after the call. Verify by inspecting
the generated header's lifting-rules comments on each method.
Fixture: `connection.execute(sql, parameters: list<value>)` is the
real driver (deferred to Checkpoint B — needs variant support
first); a simpler stand-in `list<string>` fixture validates the
pattern.
Edge cases: empty list (len=0, ptr allowed to be NULL per
wit-bindgen-c convention), None (TypeError), non-sequence
(TypeError), length-1, boundary length. Cleanup on mid-conversion
failure: free partially-converted elements + heap buffer; return
NULL with Python error set.

**A6. Record input.**
PyDict → C struct. Parse by field name. Nested records recurse.
Missing fields → KeyError. Unexpected fields → TypeError (strict).
Fixture: `record point { x: u32, y: u32 }` + echo; nested
`record line { from: point, to: point }`.

**Commit boundary.** Each sub-step compiles the generated C against
Sapera's Python 3.14 wasip2 headers (same recipe as Stage 1
validation). Commit `cpython-ext v0.2 Checkpoint A — aggregates`
after A1-A6 land + unit coverage files are committed.

### Checkpoint B — Variant marshalling

The hardest shape. SQLite's `value` has ~20 arms. The user's
constraint is explicit: **avoid 20 manually duplicated conversion
branches if the emitter can generate them systematically**.

**B1. Output (variant → PyObject).**
Mechanical table generation. For a variant `{a(T1), b(T2), …}`,
the emitter produces:

```c
switch (v.tag) {
  case <N>: /* "a" */ {
    PyObject *_payload;
    <recursive T1 → PyObject>
    return Py_BuildValue("{sO}", "<a>", _payload);  // {"tag": "a", "val": payload}
  }
  …
  default: {
    PyErr_SetString(PyExc_ValueError, "unknown variant tag");
    return NULL;
  }
}
```

Convention: Python representation is `{"tag": "<case-name>",
"val": <payload>}`. For arms without a payload, `{"tag": "<name>"}`.
Matches the hand-authored SQLite cap's convention (`{"tag": "null"}`
etc.).

**B2. Input (PyObject → variant).**
Reverse mechanical table. Parse `tag` key as string, dispatch on
it, convert `val` based on the matched arm's type.
Error cases:
- Not a dict → TypeError.
- Missing `tag` key → KeyError.
- Unknown tag → ValueError.
- Payload type mismatch → let the recursive conversion report.
- Invalid discriminants and cleanup after conversion failures
  (user requirement). Partially-constructed arms must free their
  heap allocations before returning NULL.

**B3. Variant-specific fixtures.**
- SQLite's actual `value` variant end-to-end (round-trip through
  the emitter's own output).
- A smaller synthetic `variant { none, i32-case(s32), str-case(string),
  rec-case(record { a: u32, b: string }) }` covering: no-payload,
  primitive payload, string payload, nested-record payload.
- Edge cases: invalid tag string, missing payload, extra fields,
  very-large discriminant.

**B4. Mechanical generation discipline.**
The emitter must handle any variant without further special-casing
once the per-arm shape is covered by the existing helpers. The
`value` variant's 20 arms are a stress test of this generality,
not 20 code paths in the emitter.

**Commit boundary.** `cpython-ext v0.2 Checkpoint B — variants`.
Independent unit tests ride along; the SQLite release gate still
isn't met until Checkpoint D.

### Checkpoint C — Typed resource wrappers

This replaces the v0.1 integer-handle Python surface. The
**underlying WIT representation (i32 at the ABI layer) is
preserved**; the Python-visible type changes.

**C1. Design.**

For each WIT resource in the imported interface, emit:

```c
typedef struct {
    PyObject_HEAD
    int32_t __handle;
    int _closed;      // guard against use-after-close
    int _owned;       // 1 if we hold an own<T>; 0 if borrow<T>
} _CapResource_<Name>;

static PyTypeObject _CapResource_<Name>_Type = { … };
```

Fields:
- `__handle`: the i32 the component ABI uses. The ONLY place the
  raw integer leaks outside this struct is inside the generated
  method bodies when forming a `_borrow_<name>_t` or `_own_<name>_t`
  C literal to call the wit-bindgen-c function.
- `_closed`: set to 1 after `close()` or `tp_dealloc`. Methods
  that find `_closed == 1` raise `_cap.Error("<name> is closed")`.
- `_owned`: distinguishes own-vs-borrow. `tp_dealloc` only drops
  the handle if `_owned == 1 && _closed == 0`.

**C2. Method dispatch.**

Every method on resource `<Name>` becomes a `tp_methods` entry on
`_CapResource_<Name>_Type`. The method unpacks `self` as
`_CapResource_<Name> *`, forms the `_borrow_<name>_t` C literal
from `self->__handle`, dispatches the WIT call, converts the
return.

**C3. Lifecycle semantics.**

- `__init__` is **not** exposed — resources are created only by
  static constructors or method returns.
- `close()`: idempotent; sets `_closed = 1`; if `_owned`, calls
  the WIT `_drop_own` function (**exactly once**).
- `tp_dealloc`: if `_closed == 0 && _owned == 1`, call `_drop_own`.
  Then free the struct.
- `__enter__` returns self. `__exit__` calls `close()`.

**C4. Returns.**

When a WIT method returns `own<T>`, the emitted conversion wraps
the raw i32 as `_CapResource_<T>` with `_owned = 1`. When a WIT
method returns `borrow<T>`, `_owned = 0`.

When a WIT method takes `own<T>` as an argument, the Python caller
passes an owned `_CapResource_<T>`; the emitter sets the Python
instance's `_closed = 1` to prevent double-drop. (Component model
semantics: giving an own<T> to a method transfers ownership.)

When a WIT method takes `borrow<T>`, the caller's instance remains
valid; `_closed` stays 0.

**C5. Type safety.**

A method whose signature takes `borrow<Connection>` only accepts
`_CapResource_Connection` (not any other resource type) — rejected
with TypeError. Emitter generates this check from the WIT type.

**C6. Fixtures.**

- A tiny WIT with `resource counter { new: static func() -> counter;
  increment: func(); value: func() -> u32; }`. Validates lifecycle
  without SQLite complexity.
- Use-after-close: `c = counter.new(); c.close(); c.value()` must
  raise.
- Double-close: `c.close(); c.close()` is idempotent.
- Cross-type rejection: a method accepting `borrow<A>` must reject
  a `_CapResource_B`.
- Ownership transfer: `method_takes_own(self, c)` — after the call,
  `c._closed == 1`, so a subsequent `c.method()` raises.
- `tp_dealloc` drops exactly once: construct, drop reference,
  confirm the host-side provider sees ONE drop (counted via a
  test-only counter on the provider).

**Commit boundary.** `cpython-ext v0.2 Checkpoint C — typed resources`.

### Checkpoint D — Regenerate SQLite + release gate

Where it all comes together.

**D1. Baseline capture (one-time).**
Record the hand-authored `_wasmos_sqlite_capmodule.c` SHA before
touching anything (already captured in the arc memory:
`5de3613fcca3abbe6840111710e6f1f8ffb69d86`).

**D2. Regenerate.**
Run the emitter against `crates/wasmos-py-sqlite-ext/cap/wit`.
Output replaces the hand-authored module.c.

**D3. Adapt Layer 2.**
`crates/wasmos-py-sqlite-ext/python/wasmos/sqlite.py` currently
treats Layer 1 as module-level functions returning int handles.
After Checkpoint C, Layer 1 exposes typed instances
(`_cap.session_open()` returns `_cap.Database`).

Allowed adaptations in Layer 2:
- Replace integer-plumbing with instance-plumbing.
- Replace manual `_cap.X_drop(handle)` calls with context-managed
  `with instance:` or explicit `.close()`.

Prohibited adaptations:
- Changing the Python-facing DB-API 2.0 surface
  (`sqlite.connect().execute(...)` etc.).
- Changing the 9 Sapera test files.

**D4. Rebuild.**
`bash crates/wasmos-py-sqlite-ext/scripts/build-wasmos-py-sqlite-core.sh`
produces the minimal CPython wasm with generated Layer 1 linked.

**D5. Release gate.**
`cargo test -p wasmos-py-sqlite-ext` must produce 9 passes.
`cargo test -p wasmos-py-canvas-ext` must still produce passes
(v0.1 regression).

**D6. Edge-case suite independent of 9/9.**
Per the user's second constraint, add:
- `tests/generator_edge_cases.rs` (or inside the emitter crate):
  - List empty + boundary.
  - Variant invalid tag.
  - Variant cleanup after mid-conversion failure (leak check via
    a mock allocator).
  - Resource double-drop would be a bug; test it refuses.
  - Resource type-mismatch at call site.
  - Record with missing field.

**Commit boundary.** `cpython-ext v0.2 Checkpoint D — SQLite release
gate green`. Closes v0.2.

## 4. Known architectural risks (stopping rule triggers)

Per the user's stopping rule: if a WIT shape reveals a fundamental
mismatch between generated C bindings and CPython's ownership
model, STOP and report.

Candidates to watch for:

- **Resource identity leaking across instances.** The component
  model's resource table is per-instance. If a generated binding
  conflates resources across instances, we have a semantic bug,
  not a workaround issue.
- **Variant payloads with pointer-aliasing invariants** that the
  per-arm `_free` can't preserve under partial conversion.
- **Borrow lifetime** that the Python GC can't enforce (e.g., if
  a method returns a `borrow<X>` whose validity depends on another
  resource whose Python wrapper could be dropped mid-call). SQLite
  doesn't appear to have this; flag if encountered.
- **CPython's eager-exception model vs. WIT's strict-return-type
  model.** Already addressed in Stage 1 for `result<T, E>` traps
  vs. errors; new shapes may surface analogous issues.
- **Flag sets wider than 64 members** — v0.2 scopes these out
  explicitly; raise an emitter error if encountered.

## 5. Validation strategy per checkpoint

Each checkpoint has three gates:

1. **Compile.** The generated C compiles clean against Sapera's
   Python 3.14 wasip2 headers.
2. **Shape unit tests.** A small fixture per shape round-trips
   through generated bindings. Independent of SQLite.
3. **Regression.** Canvas cross-language test passes. Previously-
   landed shapes don't regress.

Checkpoint D additionally has the SQLite release gate (9/9 Sapera
tests UNCHANGED).

## 6. Order of implementation (recommended)

```
A1  TypeDefKind::Type alias       (trivial; unblocks data/types
                                    re-export aliases)
A2  Enum input                     (output already done in Stage 1)
A3  Flags                          (narrow case; raise on >64)
A6  Record input                   (needed for value variant arms
                                    with record payloads)
A4  List output                    (batch.columns, etc.)
A5  List input                     (needed for parameters: list<value>)

B1  Variant output                 (output arm first; mechanical)
B2  Variant input                  (mechanical reverse)
B3  Edge-case suite for variants

C1-5  Typed resource wrappers     (cross-cutting; land as one commit)
C6    Lifecycle fixtures

D1  Baseline capture (already done)
D2  Regenerate SQLite
D3  Adapt Layer 2
D4  Rebuild wasm
D5  9/9 release gate
D6  Edge-case suite
```

Each is a commit boundary with its own validation.

## 7. Not expected to change

- The 9 Sapera test files
  (`crates/wasmos-py-sqlite-ext/tests/host_plumbing.rs`,
   `tests/acceptance_gates.rs`, `tests/gate_7_cross_language.rs`,
   `tests/python_acceptance_e2e.rs`).
- The two-layer architecture contract
  (`docs/design/two-layer-platform-interface.md`).
- The WIT contract (`wasmos:sqlite/session@1.0.0` +
  `wasmos:data/*`).
- `wasmos-canvas-recorder` or any Canvas-side artifact.

## 8. Not in scope for v0.2 (future arcs)

- **Streams** (`stream<batch>` via `result-set.stream`). Explicitly
  deferred.
- **Futures.**
- **Callbacks** (host-provided function pointers crossing into
  Python).
- **Async methods** (`async func`).
- **Arbitrary Python object marshalling** (`Any`, pickled objects).
- **Mohabi-side regeneration** against this emitter — JS already
  uses `wit-js-bindgen --role runtime-guest`; Canvas's hand-authored
  JS Layer 2 (if any) is a separate consideration.
- **Rename of `wit-js-bindgen`.** It is now a multi-language
  binding compiler, but renaming disrupts callers for little gain.
  Noted as a question for later.
