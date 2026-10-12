# cpython-ext emitter v0.3 — implementation plan

Status: drafted 2026-10-12. **Not authorized.** This is a
forward-looking plan written while v0.2 is still fresh; it does not
authorize implementation. Implementation begins when (a) a real
consumer requires one of these shapes, or (b) the user explicitly
authorizes an arc.

Companion to:
- `docs/design/cpython-ext-emitter-v02-plan.md` — predecessor; closed `acf34a601`.
- `docs/design/cpython-ext-emitter-v02-plan-closure.md` — v0.2 reconciliation.
- `docs/design/two-layer-platform-interface.md` — architectural contract.
- `wit-js-bindgen/src/emit/cpython_ext.rs` — emitter source.
- `[[falsifiable-acceptance]]` memory — the acceptance rule this plan is written to.

## 0. Why plan this now

v0.2 bound the emitter to Canvas + SQLite WIT shapes. The campaign
closed cleanly, but several standard WIT shapes still return
`anyhow::Error` or are absent entirely from the emitter. The next
real consumer may need one of them. Writing the plan **before** a
consumer forces a mid-arc fix lets us:

1. Scope each shape against falsifiable per-shape acceptance.
2. Avoid the v0.2 pattern where emitter work expanded in response
   to pressure from a specific consumer's quirks.
3. Give any future authorization a precut checkpoint grid instead
   of starting cold.

The plan does **not** motivate implementation on its own. Per
[[falsifiable-acceptance]], generator expansion without a named
driver is explicitly discouraged.

## 1. Scope + non-scope

### In scope

**Core type system**
- `result<T, E>` as **parameter** (return already covered in v0.2).
- `result<_, E>`, `result<T, _>`, `result` (unit) in parameter position.
- `tuple<...>` at every arity ≥ 2, both parameter and return.
- `option<T>` as a **parameter** (return already covered).
- Multi-value returns where WIT exposes them as a tuple-equivalent.

**Resource surface**
- `borrow<T>` parameter audit — confirm current coverage is complete
  for cross-interface borrows, borrows inside aggregates
  (`list<borrow<T>>`, `record { r: borrow<T> }`), and borrows
  returned by methods (likely illegal in WIT; confirm then document).
- Resources returned from methods or constructors (not just the
  `static new` pattern v0.2 exercised).
- Imported resources — host-provided resources whose methods are
  called from Python. v0.2 only exported.
- `list<own<T>>` and `list<borrow<T>>`.

**Interface/world shape**
- Multi-interface worlds (Canvas and SQLite are one-interface each).
- `use` imports across interfaces inside one world (type sharing).
- Bidirectional types — the same user-defined type both imported
  and exported.

**Edge-case closure**
- Flags > 64 bits (currently `anyhow::Error`; map to Python `int`
  via a flags-set view backed by `PyLong_FromUnsignedLongLong`
  chains or a tagged bytearray).
- Nested variants (variant arm whose payload is another variant).
- Deeply nested aggregates: `list<record { v: variant { ... } }>`
  — v0.2 may not have exercised this exact depth.

### Explicitly out of scope

- `future<T>` — intentionally deferred since v0.1.
- `stream<T>` — intentionally deferred since v0.1.
- `async func` — paired with futures/streams.
- Callbacks / host-provided function pointers crossing into Python.
- Arbitrary Python object marshalling (`Any`, pickled objects).
- Component composition (the emitter emits for a single component;
  composition is `wasmos-compose`'s job).
- Resource subtyping / inheritance — not a WIT feature today.
- Renaming `wit-js-bindgen` to reflect its multi-language role.
- Mohabi-side regeneration against this emitter.
- Non-cpython-ext roles (`runtime-guest`, etc.). This plan is
  cpython-ext-only.

## 2. Shape audit — confirmed status in current emitter

Grep against `wit-js-bindgen/src/emit/cpython_ext.rs` at
`acf34a601`:

| Shape | TypeDefKind arm present? | Direction | v0.3 action |
|---|---|---|---|
| `Type` (alias) | yes | both | audit, no change expected |
| `Enum` | yes | both | no change |
| `Flags` ≤64 | yes | both | no change |
| `Flags` >64 | returns `anyhow::Error` | — | **implement** (edge-case D) |
| `Record` | yes | both | audit nested variant inside record |
| `List` | yes | both | audit `list<own<T>>`, `list<borrow<T>>` |
| `Option` | yes | both | audit **parameter** direction |
| `Variant` | yes | both | audit nested variant |
| `Result` | yes | **return only** per `marshal_result_return` | **implement parameter direction** (A) |
| `Handle::Own` | yes | both | audit method-return of resource |
| `Handle::Borrow` | yes | both | audit aggregate-nested borrow |
| `Tuple` | **absent** | — | **implement** (A) |
| `Future` | absent | — | out of scope |
| `Stream` | absent | — | out of scope |
| Resource (imported) | not exercised | — | **implement** (B) |

Checkpoint A's first slice is to turn each "audit" row into either
"no change" or a concrete sub-slice. The audit is itself gated:
produce a WIT fixture that exercises the row, generate, compile,
run — if it works, mark the row done.

## 3. Shape presence in real wasmos / WASI WITs

Scanned `.wit` files in-tree (ignoring vendored copies):

| Shape | Observed in | Count |
|---|---|---|
| `result<T, E>` | wasi:sockets (every method), wasmos:sqlite, wasmos:data | high |
| `tuple<...>` | wasi:sockets `ipv4-address`, `ipv6-address`, TCP `accept`, UDP `%stream` | ~45 across workspace |
| `borrow<T>` | wasi:sockets `network`, `error`; wasmos:sqlite methods | high |
| `option<T>` standalone | wasi:sockets `remote-address`, wasmos:data | medium |
| `result<option<T>, E>` | wasi:sockets `resolve-next-address` | medium |
| `result<tuple<...>, E>` | wasi:sockets TCP `finish-connect`, `accept` | medium |

The real-consumer validation in Checkpoint E picks the smallest
subset of WASI sockets that exercises `tuple`, `result-param`,
`borrow`-in-aggregate without pulling in futures/streams.

## 4. Falsifiable release gate

v0.3 **lands** when **all** of the following hold:

1. **Per-shape fixture tests.** Each checkpoint lands a WIT
   fixture under
   `wit-js-bindgen/tests/fixtures/cpython_ext_v03_*.wit` that
   exercises exactly the shape in question. For each fixture:
   - Emitter output compiles under wasi-sdk-33 clang against
     wasip2 CPython 3.14 headers (same gate as v0.2 §5).
   - A native-build test harness instantiates and exercises the
     generated extension end-to-end under python3.14.
   - A string-pattern assertion test verifies the emitter output
     contains the expected generated identifiers (mirrors
     `cpython_ext_counter_emitter.rs`).

2. **Edge-case suite extension.** `tests/generator_edge_cases.rs`
   gets new named sub-tests per v0.3 shape, 1:1 with §7 bullets:
   `d7_tuple_arity_mismatch`, `d7_result_param_err_arm_type_mismatch`,
   `d7_imported_resource_cross_type_reject`, etc.

3. **Real-consumer validation.** One of
   `{wasi:sockets slice, wasmos:data extended, a new wasmos:timers draft}`
   is regenerated through the v0.3 emitter; a 1-test smoke
   demonstrates no regression against its pre-v0.3 behavior
   (or, if newly introduced, that the test passes at all).

4. **No v0.2 regression.** The 483-test suite at `acf34a601`
   remains green. The 9/9 Sapera SQLite release gate stays green.
   Canvas cross-language test stays green.

5. **Memory-leak gate (same mock allocator as v0.2 §D6).**
   Each new per-shape fixture passes alloc==free count under
   mid-conversion-failure injection.

The release gate is complete when (1)-(5) hold. Non-falsifiable
grounds for continuing iteration (speculative future shapes,
generator-expansion desires beyond this plan) are **out of
bounds** per [[falsifiable-acceptance]].

## 5. Checkpoint plan

Each checkpoint is a self-contained slice. Order chosen so earlier
checkpoints do not depend on later ones.

### Checkpoint A — Core type system expansion

#### A1. `result<T, E>` in parameter position

Current emitter calls `marshal_result_return` only on return.
Parameters that are `result<T, E>` are not reachable from any
in-tree WIT today, but WASI's component-model surfaces have been
flirting with it. v0.3 goal: accept a Python 2-tuple
`(True, ok_value)` / `(False, err_value)` **or** raise on malformed
shape, mirroring the strict record contract from v0.2.

**Fixture.** `cpython_ext_v03_result_param.wit`:
```wit
interface iface {
    echo-result: func(x: result<u32, string>) -> result<u32, string>;
    echo-result-unit: func(x: result<_, string>) -> result<_, string>;
}
```

**Acceptance.**
- `echo-result((True, 42))` returns `(True, 42)`.
- `echo-result((False, "oops"))` returns `(False, "oops")`.
- Non-2-tuple → `TypeError`.
- First element not bool → `TypeError`.
- `(True, "not-u32")` → `TypeError`.
- Mid-conversion failure frees both arms correctly (mock
  allocator alloc==free).

**Edge-case sub-tests.** `d7_result_param_err_arm_type_mismatch`,
`d7_result_param_malformed_shape`.

#### A2. `tuple<...>`

Entirely new TypeDefKind arm. Map to Python tuple positionally.

**Fixture.** `cpython_ext_v03_tuple.wit`:
```wit
interface iface {
    echo-pair: func(p: tuple<u32, string>) -> tuple<u32, string>;
    ipv4: func(a: tuple<u8, u8, u8, u8>) -> tuple<u8, u8, u8, u8>;
    nested: func(p: tuple<u32, tuple<string, bool>>) -> tuple<u32, tuple<string, bool>>;
}
```

**Acceptance.**
- Arity mismatch → `TypeError`.
- Element-type mismatch → `TypeError` with correct index named.
- Nested tuple round-trips.
- `wit-bindgen-c` emits tuples as flat C structs; emitter must
  track its field names (`.f0`, `.f1`, ...).

**Implementation note.** Tuple fields in wit-bindgen-c are named
`f0, f1, ...`. The emitter must track this convention; a wrong
name produces silent `wit-bindgen-c` output drift that v0.2's
test harness would catch at compile time.

#### A3. `option<T>` in parameter position (audit)

v0.2's `marshal_py_in` handles `TypeDefKind::Option(inner)` at
line 1255. Audit confirms this is already reachable; the slice is
a **fixture + test**, not new emitter code, unless the audit
surfaces a gap.

**Fixture.** `cpython_ext_v03_option_param.wit`:
```wit
interface iface {
    echo-opt: func(x: option<u32>) -> option<u32>;
    echo-opt-rec: func(x: option<point>) -> option<point>;
    record point { x: u32, y: u32 }
}
```

**Acceptance.** `None`, `42`, `{"x":1,"y":2}` round-trip. Invalid
inner → `TypeError`.

#### A4. Multi-value returns — RESOLVED: not a current WIT feature

Modern WIT (wit-parser 0.230+) only supports a single return type.
The historical named multi-value syntax `-> (first: ..., second: ...)`
was removed from the grammar. The modern equivalent is `-> tuple<T, U>`,
which §A2 already covers.

**Decision.** No emitter work. §A4 subsumed by §A2. Attempting to
author the named-return WIT at wit-parser 0.244 produces `expected a
type, found '('`.

### Checkpoint B — Resource surface expansion

#### B1. Resources returned from methods

v0.2 exercised `static new -> own<T>`. B1 adds:
```wit
resource builder {
    new: static func() -> builder;
    with-flag: func(f: bool) -> builder;   // self-method returns new resource
    build: func() -> own<result>;
}
resource result {
    value: func() -> u32;
}
```

**Acceptance.** Chainable `builder().with-flag(true).build().value()` from Python.
Lifetime: each returned resource is a distinct typed instance; close() on parent does not drop child.

#### B2. Imported resources — RESOLVED: already covered

In the cpython-ext role, every interface in the WIT world is an
IMPORT from the component's perspective — the host provides, the
Python extension consumes. Every resource test in v0.1/v0.2/v0.3-§B1
has exercised the imported-resource path (`world ... { import iface; }`
with resources defined in `iface`). The emitter generates:

- Module-level static-constructor function (`host_timer_make_clock`).
- Typed resource wrapper (`Clock`) with instance methods.
- Drop plumbing on wrapper destruction.

A Python-side EXPORT (the extension implementing an interface the
host then calls into) is a different generation model — not what
"imported resource" meant in the plan draft, and not what the
cpython-ext role targets today.

**Decision.** No emitter work. §B2 subsumed by §B1 and every
prior resource-shaped fixture.

#### B3. `list<own<T>>` / `list<borrow<T>>`

Lists of resources. v0.2's list emitter handles primitives + records
+ strings. Confirm handle lists work.

**Fixture.** `cpython_ext_v03_list_handles.wit`:
```wit
resource token {
    new: static func() -> token;
    id: func() -> u32;
}
interface iface {
    collect: func(ts: list<borrow<token>>) -> list<u32>;
    harvest: func(ts: list<own<token>>) -> u32;
}
```

**Acceptance.**
- `collect` reads IDs without consuming (counted drops: 0).
- `harvest` consumes all tokens (counted drops: N).
- Cross-type element in list → `TypeError` with index.

### Checkpoint C — Interface/world shape

#### C1. Multi-interface world

v0.2 generates one Python module per world. v0.3: a world with
two interfaces produces two sub-modules or one with both namespaces.

**Fixture.** `cpython_ext_v03_multi_iface.wit`:
```wit
interface alpha {
    greet: func(name: string) -> string;
}
interface beta {
    length: func(s: string) -> u32;
}
world w {
    export alpha;
    export beta;
}
```

**Acceptance.** `cap.alpha.greet(...)` and `cap.beta.length(...)`
both work; no symbol collision.

**Open design question.** Should the emitter nest modules
(`cap.alpha`) or flatten (`cap_alpha_greet`)? Decide at authorization
time; v0.2 flattens with `CURRENT_IFACE_PREFIX`.

#### C2. `use` imports across interfaces

```wit
interface types { type my-id = u32; record point { x: my-id, y: my-id } }
interface drawer { use types.{point}; draw: func(p: point); }
```

**Acceptance.** The emitter resolves `point` from `types` when
generating `drawer`; no duplicate record emission; one struct in
C with one marshalling pair in Python.

#### C3. Bidirectional types

Same type imported and exported.

```wit
interface iface {
    use types.{color};
    pick: func() -> color;
    use: func(c: color);
}
```

**Acceptance.** One PyTypeObject (or one enum module constant set)
for `color`; marshalling the same object through import and export
produces identical C bytes.

### Checkpoint D — Edge-case closure

#### D1. Flags > 64 bits — RESOLVED: upstream wit-bindgen-c limit

Verified at v0.3-authorization time (wit-bindgen 0.62): wit-bindgen-c
itself panics on flags > 64 members with
`unimplemented flags U32(3)` before any emitter work could run. The
emitter cannot provide a 128-bit flags surface because there is no
C-level typedef to marshal to.

**Decision.** Retain the emitter's current `anyhow::Error` and
emit-time warning. The existing `shapes_flags_over_64_emits_clear_error`
test validates the error path. Lifting the cap is tracked as an
upstream wit-bindgen gap, not a cpython-ext gap.

#### D2. Nested variants

```wit
variant inner { a, b(u32) }
variant outer { x, y(inner), z(string) }
```

Variant payload is another variant.

**Acceptance.** Round-trip `{"y": {"a": null}}`, `{"y": {"b": 7}}`,
etc. Mid-conversion failure in inner frees outer's tag string.

#### D3. Deeply nested aggregates

`list<record { v: variant { empty, items(list<string>) } }>`.

**Acceptance.** Round-trip; mock allocator alloc==free under
mid-element-failure injection, mirroring v0.2 §D6's leak check.

**Shipped** (plan-exact shape). Nested-list emission in both
`emit_record_field_marshal` and `emit_scalar_from_pyobject` uses
fresh suffix names for every loop-local (`_fast`, `_n`, `_i`,
`_elem`, inner-slot) so inner declarations don't shadow outer scope.
The `_slot`-in-its-own-initializer C UB that blocked an earlier
scoped attempt is resolved by the fresh naming.

### Checkpoint E — Real-consumer validation + release gate

Regenerate one of:

**Option 1.** A WASI sockets slice (just `tcp.start-bind` + `local-address`,
no futures/streams). Exercises `result<T, E>`, `borrow<T>`, `tuple<...>`,
`option<T>`. No current wasmos code consumes this; it's a validation-only
fixture.

**Option 2.** Extend the SQLite WIT with a `tuple<i64, string>` row-ID
return. Low invasiveness; the SQLite consumer is already a release gate.

**Option 3.** A newly drafted `wasmos:timers` WIT with 2-3 methods
exercising most v0.3 shapes. Risk: synthetic driver, same anti-pattern
[[falsifiable-acceptance]] warns against.

Recommendation at plan time: **Option 1** when B2 (imported resources)
is done, else **Option 2**. Decide at authorization time with the user.

**Release gate.** All of §4's five conditions hold. The arc closes
here. No extension of scope mid-arc.

## 6. Order of implementation (recommended)

```
A1  result<T, E> parameter        (reuses existing result machinery)
A3  option<T> parameter audit     (fixture-only unless gap found)
A2  tuple<...>                    (new TypeDefKind arm; central)
A4  multi-value returns           (depends on A2's out-param shape)

B1  resource-returning methods    (small extension to existing handle code)
B3  list<own<T>>/list<borrow<T>>  (small extension to list emitter)
B2  imported resources            (largest; may uncover upstream gaps)

C1  multi-interface world         (naming convention decision point)
C2  use imports across interfaces (depends on C1)
C3  bidirectional types           (depends on C1 + C2)

D1  flags >64                     (independent)
D2  nested variants               (independent)
D3  deeply nested aggregates      (depends on A2, D2)

E1  real-consumer validation      (release gate)
```

Each line is a commit boundary with its own fixture + per-shape
tests + edge-case sub-tests.

## 7. Not expected to change

- `wit-js-bindgen/src/emit/transpile.rs` — the `slots > 16`
  variant lowering rule from `a6a941fd2` is final.
- `wasmos-canvas-recorder` or any Canvas Layer 2.
- The two-layer platform interface contract.
- The 9 Sapera test files unchanged (same guarantee as v0.2).
- The 483-test suite at `acf34a601` stays green through every v0.3
  commit.

## 8. Risks and known-hard items

**R1. Imported resources (B2) may need upstream wit-bindgen-c work.**
If generated C does not expose the import shape v0.3 needs,
B2 slips, and the plan documents it as an upstream gap. Follow
[[wasmos-foundational-correctness]]: fix properly in wit-bindgen-c
rather than hack the Python side.

**R2. Multi-interface naming (C1) is a one-way design decision.**
Nested vs flattened modules will be visible in every v0.3+
consumer's Python API. Must agree with the user before writing C1.

**R3. Flags >64 (D1) may be a wit-bindgen-c constraint.**
If upstream caps at 64, the emitter cannot express 128-bit flags
regardless of our effort. Document and defer in that case.

**R4. Scope creep.** v0.2 experienced ~15 rounds of post-closure
Stop-hook iteration against shifting demands. v0.3 explicitly
binds its release gate to §4's five enumerated conditions. If a
reviewer (human or automated) wants to extend scope mid-arc, they
must either name a specific reproducible failure or open v0.4.

**R5. Lack of real consumer.** None of the v0.3 shapes block a
named consumer today. Per [[falsifiable-acceptance]], this plan
is a **pre-authorization** document. Authorization still requires
either a consumer surfacing a need or the user explicitly
starting the arc.

## 9. Explicit non-authorization

This file does **not** authorize implementation. It is a design
artifact. Implementation starts only when:

- A real consumer's WIT uses a shape listed in §1, **and** that
  consumer's work is blocked without emitter support, **or**
- The user explicitly says "start v0.3 Checkpoint X" (or equivalent).

Writing the plan now is cheap. Writing code now would re-enter
the generator-expansion-for-its-own-sake pattern the
[[cpython-ext-v02-arc]] closed against.
