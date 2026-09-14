# Hand-authored fixtures for the Option E Phase 2c transpile tests

Every fixture in `tests/fixtures/wasm/8*.wasm` is hand-authored (no
compiler emission) so the transpile test suite can drive the emitter
through known-shape corners without depending on cargo-component or a
Rust guest toolchain.

## 50-canon-post-return.wasm — Phase C C2 post-return option surface

Direct component-form WAT ([`50-canon-post-return.wat`](50-canon-post-return.wat)).
Single core module + a canon.lift carrying a `(post-return (core func
$pr))` option. Snapshot-inspect only — asserts the reader surfaces
`post_return_core_index: Some(_)` on the lift's `CanonOptions`.
Consumed by `tests/canon_options.rs::c2_canon_post_return_surfaces`.

```sh
wasm-tools parse \
  tests/fixtures/wat/50-canon-post-return.wat \
  -o tests/fixtures/wasm/50-canon-post-return.wasm
```

## 51-canon-async.wasm — Phase C C2 async + callback option surface

Direct component-form WAT ([`51-canon-async.wat`](51-canon-async.wat)).
Single core module + a canon.lift carrying `async` and `(callback
(core func $cb))`. Snapshot-inspect only — asserts the reader surfaces
`is_async: true` and `callback_core_index: Some(_)` on the lift's
`CanonOptions`. Consumed by
`tests/canon_options.rs::c2_canon_async_callback_surfaces`.

```sh
wasm-tools parse \
  tests/fixtures/wat/51-canon-async.wat \
  -o tests/fixtures/wasm/51-canon-async.wasm
```

## 52-canon-string-utf16.wasm — Phase C C2 UTF-16 string-encoding surface

Direct component-form WAT ([`52-canon-string-utf16.wat`](52-canon-string-utf16.wat)).
Single core module + a canon.lift returning `string` with
`string-encoding=utf16`. Snapshot-inspect only — asserts the reader
records `string_encoding: Utf16` on the lift's `CanonOptions`. The
emitter still assumes UTF-8 at C2; this only proves the discipline is
recorded. Consumed by
`tests/canon_options.rs::c2_canon_string_utf16_surfaces`.

```sh
wasm-tools parse \
  tests/fixtures/wat/52-canon-string-utf16.wat \
  -o tests/fixtures/wasm/52-canon-string-utf16.wasm
```

## 45-composed-async.wasm — composed-async two-scope future<u32> hand-off (Phase C C6d)

Direct component-form WAT ([`45-composed-async.wat`](45-composed-async.wat)).
Two nested components composed at root: a `$producer` canon-lifts
`produce: async func() -> future<u32>`, and a `$consumer` imports that
instance, canon-lowers `produce` with `async`, and canon-lifts its own
`do-work: async func() -> future<u32>` re-exported at the top level.
The first fixture that exercises transpile-role scheduler wiring across
two scopes; feeds `tests/snapshots.rs::composed_async`.

```sh
wasm-tools parse \
  tests/fixtures/wat/45-composed-async.wat \
  -o tests/fixtures/wasm/45-composed-async.wasm
```

## 80-two-modules.wasm — cross-module wiring

Direct component-form WAT (this file:
[`80-two-modules.wat`](80-two-modules.wat)). Two core modules; module
`$app` imports `env.add` from module `$lib`. Rebuild:

```sh
wasm-tools parse \
  tests/fixtures/wat/80-two-modules.wat \
  -o tests/fixtures/wasm/80-two-modules.wasm
```

## 81-host-imported.wasm — canon-lowered host trampoline

Direct component-form WAT ([`81-host-imported.wat`](81-host-imported.wat)).
Component-level import `log-i32` is `canon lower`-ed into a synthetic
core instance whose `log` export the core module imports as
`env.log`. Rebuild:

```sh
wasm-tools parse \
  tests/fixtures/wat/81-host-imported.wat \
  -o tests/fixtures/wasm/81-host-imported.wasm
```

## 90-nested-simple.wasm — single nested-component (Phase 2e)

Direct component-form WAT ([`90-nested-simple.wat`](90-nested-simple.wat)).
Root component defines a nested component `$inner` that holds one
core module; root instantiates `$inner` and aliases its exported
`add-one` back into the root's exports. Simplest possible
nested-component shape. Exercises: descent through `ComponentSection`,
`ComponentInstance::Instantiate` at root, alias-of-instance-export
resolution across scopes.

```sh
wasm-tools parse \
  tests/fixtures/wat/90-nested-simple.wat \
  -o tests/fixtures/wasm/90-nested-simple.wasm
```

## 91-wac-plug.wasm — wac-plug adapter boundary (Phase 2e)

Built via `wac plug` from a hand-authored plug+socket pair. The
socket imports `local:sock/iface-a`; the plug exports it. `wac plug`
composes them into a self-contained component (0 top-level imports).
Exercises the cross-scope alias resolver: the socket's canon-lower of
`iface-a.do-add` must resolve back through the outer scope's
instantiate args + the plug's exported instance to the plug's core-func
export — a **scalar-only pass-through** in Phase 2e (no JS-mediated
marshaling; the canonical-ABI lift-then-lower on a scalar signature
is the identity bitcast, so wasm→wasm direct-call preserves value).

```sh
# Prerequisite: a working `wac` (>= 0.10) on PATH.
cd $(mktemp -d)
cat > socket.wit <<'WIT'
package local:sock;
interface iface-a { do-add: func(x: u32, y: u32) -> u32; }
interface iface-b { add-two: func(n: u32) -> u32; }
world sock { import iface-a; export iface-b; }
WIT
cat > plug.wit <<'WIT'
package local:sock;
interface iface-a { do-add: func(x: u32, y: u32) -> u32; }
world plug { export iface-a; }
WIT
cat > socket.wat <<'WAT'
(module
  (import "local:sock/iface-a" "do-add" (func $add (param i32 i32) (result i32)))
  (func (export "local:sock/iface-b#add-two") (param i32) (result i32)
    local.get 0 i32.const 2 call $add)
  (memory (export "memory") 1))
WAT
cat > plug.wat <<'WAT'
(module
  (func (export "local:sock/iface-a#do-add") (param i32 i32) (result i32)
    local.get 0 local.get 1 i32.add)
  (memory (export "memory") 1))
WAT
wasm-tools component embed --world sock socket.wit socket.wat -o socket.embed.wasm
wasm-tools component new socket.embed.wasm -o socket.wasm
wasm-tools component embed --world plug plug.wit plug.wat -o plug.embed.wasm
wasm-tools component new plug.embed.wasm -o plug.wasm
wac plug --plug plug.wasm socket.wasm -o - \
  > $OLDPWD/tests/fixtures/wasm/91-wac-plug.wasm
```

## 93-nested-string-boundary.wasm — cross-scope string trampoline (Phase 2h)

Same `wac plug` shape as `91-wac-plug.wasm` but with STRING-typed
args and results, so the composed component exercises the Phase 2h
non-scalar cross-scope trampoline emitter. The plug echoes the input
string via `memory.copy`; the socket wraps `greet` and re-exports it
as `iface-b.welcome`. `wac plug` composes them so the socket's
canon-lower of `iface-a.greet` reaches back to the plug's
canon-lifted export across two component memories.

Verifies the P2h correctness gate: JS user calls
`exp["local:sock/iface-b"].welcome("hello world")` → root's memory
receives "hello world" → top-level trampoline lifts from root and
lowers into socket → socket's welcome invokes greet through the
socket→plug trampoline that lifts from socket and lowers into plug →
plug echoes; the returned string is patched back through both
trampolines to the caller's return area in root's memory. Round-trip
is bytes-exact: no zeros, no reordering, no truncation.

The WAT is split into two files
([`93-plug.wat`](93-plug.wat) + [`93-socket.wat`](93-socket.wat))
because `wac plug` needs two components. Rebuild:

```sh
wac_root=$(mktemp -d)
cp tests/fixtures/wat/93-plug.wat "$wac_root/plug.wat"
cp tests/fixtures/wat/93-socket.wat "$wac_root/socket.wat"
cd "$wac_root"
cat > socket.wit <<'WIT'
package local:sock;
interface iface-a { greet: func(name: string) -> string; }
interface iface-b { welcome: func(who: string) -> string; }
world sock { import iface-a; export iface-b; }
WIT
cat > plug.wit <<'WIT'
package local:sock;
interface iface-a { greet: func(name: string) -> string; }
world plug { export iface-a; }
WIT
wasm-tools component embed --world sock socket.wit socket.wat -o socket.embed.wasm
wasm-tools component new socket.embed.wasm -o socket.wasm
wasm-tools component embed --world plug plug.wit plug.wat -o plug.embed.wasm
wasm-tools component new plug.embed.wasm -o plug.wasm
wac plug --plug plug.wasm socket.wasm -o \
  $OLDPWD/tests/fixtures/wasm/93-nested-string-boundary.wasm
```

## 94-nested-list-boundary.wasm — cross-scope list<u32> trampoline (Phase 2h)

Same `wac plug` shape as `93-nested-string-boundary.wasm` but the
boundary carries `list<u32>` — the trampoline exercises the POD-list
memcpy path (per-element size = 4, alignment = 4) rather than the
UTF-8 string path.

The plug's `sum` reduces the list; the socket's `pass` forwards
without transformation. Verifies bytes-exact list transfer across
component memories.

```sh
# Same recipe as 93 with the following WIT + WAT sources:
cat > socket.wit <<'WIT'
package local:sock;
interface iface-a { sum: func(xs: list<u32>) -> u32; }
interface iface-b { pass: func(xs: list<u32>) -> u32; }
world sock { import iface-a; export iface-b; }
WIT
cat > plug.wit <<'WIT'
package local:sock;
interface iface-a { sum: func(xs: list<u32>) -> u32; }
world plug { export iface-a; }
WIT
# ...then embed + compose per the 93 recipe, output to
# tests/fixtures/wasm/94-nested-list-boundary.wasm.
```

## 96-nested-record-boundary.wasm — cross-scope compound record (Phase 2i)

Same `wac plug` shape as `94-nested-list-boundary.wasm`, but the
top-level `iface-b#pack-and-sum` export carries a compound record
`{ x: u32, y: u32 }` as an ARG and returns a compound record
`{ sum: u32, scaled-x: f32, scaled-y: f32 }` (mixed-type fields,
indirect return per canonical ABI). The wac-plug INTERNAL boundary
(socket→plug) stays scalar-only (`iface-a.add(u32, u32) -> u32`) so
this fixture isolates the Phase 2i compound record path to the
top-level cross-scope trampoline (ctx-typed lookup succeeds, the
memory-parameterized `emit_flat_lower_mem` + `lift_flat_expr_mem`
helpers marshal fields verbatim, indirect-return path uses
`_lift_Packed` / `_lower_Packed` compound helpers).

```sh
# Same recipe as 93 with the following WIT + WAT sources:
cat > socket.wit <<'WIT'
package local:sock;

interface iface-a {
  add: func(x: u32, y: u32) -> u32;
}

interface iface-b {
  record point { x: u32, y: u32 }
  record packed { sum: u32, scaled-x: f32, scaled-y: f32 }
  pack-and-sum: func(p: point, scale: f32) -> packed;
}

world sock { import iface-a; export iface-b; }
WIT
cat > plug.wit <<'WIT'
package local:sock;
interface iface-a { add: func(x: u32, y: u32) -> u32; }
world plug { export iface-a; }
WIT
# ...then embed + compose per the 93 recipe, output to
# tests/fixtures/wasm/96-nested-record-boundary.wasm.
```

## 97-nested-variant-boundary.wasm — cross-scope variant + option (Phase 2i)

Same `wac plug` shape but the top-level `iface-b#classify` export
carries an `option<u32>` PARAM (indirect on the JS caller side per
emit_export_body's `contains_variant` upgrade, flat on the wasm target
per canonical ABI — trampoline bridges the mismatch) and returns a
`variant shape { small(u32), medium(u32), large(u32) }`. Exercises
Phase 2i's asymmetric src/dst calling-convention handling and the
compound variant lift + lower path in the ctx-typed trampoline.

```sh
cat > socket.wit <<'WIT'
package local:sock;
interface iface-a { identity: func(n: u32) -> u32; }
interface iface-b {
  variant shape { small(u32), medium(u32), large(u32) }
  classify: func(threshold: option<u32>, n: u32) -> shape;
}
world sock { import iface-a; export iface-b; }
WIT
# ...then embed + compose per the 93 recipe, output to
# tests/fixtures/wasm/97-nested-variant-boundary.wasm.
```

## 98-sig-typed-record-boundary.wasm — sig-typed compound record (Phase 2j)

Same `wac plug` shape but this time the compound record boundary is
placed on the wac-plug INTERNAL boundary (socket→plug, `iface-a`).
The world exposes only `iface-b.sum-of-packed(x, y, scale) -> u32`,
a scalar-only signature — so the ctx-typed trampoline path never
sees the compound. The socket's ComponentImportSection is the ONLY
place the compound WIT record types are recoverable, which forces
the wasmparser sig extractor's compound-with-fields path (Phase 2j's
`RecordPod`) rather than the ctx-typed path (Phase 2i.1's ctx-aware
body).

The plug's `iface-a.pack-and-sum(point, scale) -> packed` returns a
12-byte compound `{sum: u32, scaled-x: f32, scaled-y: f32}`. The
socket calls it internally and returns just the `sum` field. Before
Phase 2j the sig-typed trampoline hardcoded a 16-byte memcpy of the
return-area, which was silent over-read + over-write for records
smaller than 16 bytes. Phase 2j's `RecordPod { size, align, ... }`
tracks the exact byte size (12) and emits the correct memcpy.

```sh
# Same recipe as 93 with the following WIT + WAT sources:
cat > socket.wit <<'WIT'
package local:sock;

interface iface-a {
  record point { x: u32, y: u32 }
  record packed { sum: u32, scaled-x: f32, scaled-y: f32 }
  pack-and-sum: func(p: point, scale: f32) -> packed;
}

interface iface-b {
  sum-of-packed: func(x: u32, y: u32, scale: f32) -> u32;
}

world sock { import iface-a; export iface-b; }
WIT
cat > plug.wit <<'WIT'
package local:sock;
interface iface-a {
  record point { x: u32, y: u32 }
  record packed { sum: u32, scaled-x: f32, scaled-y: f32 }
  pack-and-sum: func(p: point, scale: f32) -> packed;
}
world plug { export iface-a; }
WIT
# ...then embed + compose per the 93 recipe, output to
# tests/fixtures/wasm/98-sig-typed-record-boundary.wasm.
```

## 9B-nested-result-boundary.wasm — sig-typed result<enum, enum> (Phase 2ℓ.6)

Same `wac plug` shape as `98-sig-typed-record-boundary.wasm` but the
INTERNAL boundary carries `result<enum status-code, enum err-code>` —
the exact shape that adopted `wasi:filesystem/types#[method]descriptor.
get-type` returned in the Phase 2ℓ trap diagnosis. Before Phase 2ℓ.6
the sig-typed extractor collapsed this to `WitPrimType::Aggregate` and
the trampoline copied 8 bytes verbatim, clobbering 6 stale bytes of
the caller's realloc window (silent adjacent-record corruption).

The Phase 2ℓ.6 `Variant { size, align, disc_size, num_cases }` extraction
computes the canonical-ABI layout (2 bytes here: 1-byte disc + 1-byte
enum payload, align 1) and emits an EXACT-size memcpy plus a
discriminant guard that fail-loud-throws on out-of-range disc bytes.

The socket writes sentinel bytes past the 2-byte return-area and
checks them after the trampoline returns — a Phase 2ℓ.5 pre-fix
trampoline's 8-byte memcpy would corrupt the sentinel; the Phase 2ℓ.6
2-byte memcpy leaves it intact.

```sh
wac_root=$(mktemp -d)
cp tests/fixtures/wat/9B-plug.wat "$wac_root/plug.wat"
cp tests/fixtures/wat/9B-socket.wat "$wac_root/socket.wat"
cd "$wac_root"
cat > socket.wit <<'WIT'
package local:sock;
interface iface-a {
  enum status-code { ready, running, stopped }
  enum err-code { not-found, invalid-input }
  get-status: func(id: u32) -> result<status-code, err-code>;
}
interface iface-b {
  status-tag: func(id: u32) -> u32;
}
world sock { import iface-a; export iface-b; }
WIT
cat > plug.wit <<'WIT'
package local:sock;
interface iface-a {
  enum status-code { ready, running, stopped }
  enum err-code { not-found, invalid-input }
  get-status: func(id: u32) -> result<status-code, err-code>;
}
world plug { export iface-a; }
WIT
wasm-tools component embed --world sock socket.wit socket.wat -o socket.embed.wasm
wasm-tools component new socket.embed.wasm -o socket.wasm
wasm-tools component embed --world plug plug.wit plug.wat -o plug.embed.wasm
wasm-tools component new plug.embed.wasm -o plug.wasm
wac plug --plug plug.wasm socket.wasm -o \
  $OLDPWD/tests/fixtures/wasm/9B-nested-result-boundary.wasm
```

## 9C-nested-variant-boundary.wasm — sig-typed general variant (Phase 2ℓ.6)

Same `wac plug` shape but the INTERNAL boundary carries a general
`variant event { tick, ping(u32), reset }` return — three cases with
MIXED payload/no-payload arms and a u32-typed payload that forces
4-byte-align padding after the 1-byte discriminant (total 8 bytes at
align 4). Verifies Phase 2ℓ.6's `variant_layout` computes disc +
aligned-payload correctly for a general variant with resolved arm
byte layouts.

The socket exports `iface-b.encode(n) -> u32 = (disc << 24) |
(payload & 0x00ffffff)` so callers can verify both the disc AND the
payload made it through cleanly.

```sh
wac_root=$(mktemp -d)
cp tests/fixtures/wat/9C-plug.wat "$wac_root/plug.wat"
cp tests/fixtures/wat/9C-socket.wat "$wac_root/socket.wat"
cd "$wac_root"
cat > socket.wit <<'WIT'
package local:sock;
interface iface-a {
  variant event { tick, ping(u32), reset }
  dispatch: func(n: u32) -> event;
}
interface iface-b {
  encode: func(n: u32) -> u32;
}
world sock { import iface-a; export iface-b; }
WIT
cat > plug.wit <<'WIT'
package local:sock;
interface iface-a {
  variant event { tick, ping(u32), reset }
  dispatch: func(n: u32) -> event;
}
world plug { export iface-a; }
WIT
wasm-tools component embed --world sock socket.wit socket.wat -o socket.embed.wasm
wasm-tools component new socket.embed.wasm -o socket.wasm
wasm-tools component embed --world plug plug.wit plug.wat -o plug.embed.wasm
wasm-tools component new plug.embed.wasm -o plug.wasm
wac plug --plug plug.wasm socket.wasm -o \
  $OLDPWD/tests/fixtures/wasm/9C-nested-variant-boundary.wasm
```

## 9D-nested-result-record-boundary.wasm — sig-typed record-with-option-field (Phase 2ℓ.7)

Same `wac plug` shape but the INTERNAL boundary carries
`result<meta, error-code>` where `meta` is a record with an
`option<ts>` field (`ts` = record { seconds: u64, nanoseconds: u32 }).
This is the exact shape-class the adopted
`wasi:filesystem/types#[method]descriptor.stat` returned via its
`option<datetime>` fields inside `descriptor-stat` — the load-bearing
pre-`fs-open` trap origin per Phase 2ℓ.6 landing doc §4.

Canonical ABI layout on wasm32:
* `ts` = 16 bytes (u64 + u32 pad to align 8)
* `option<ts>` = 24 bytes (1-byte disc + 7-byte pad + 16-byte payload)
* `meta` = 40 bytes (1-byte kind + 7-byte pad + 8-byte size + 24-byte ts)
* `result<meta, error-code>` = 48 bytes (1-byte disc + 7-byte pad + 40-byte payload)

Before Phase 2ℓ.7 the sig-typed extractor bailed on the non-POD
option field (`try_record_pod` requires pure POD fields), so
`descriptor-stat`-shape records became `WitPrimType::Aggregate` and
the outer result's `arm_layout` couldn't resolve → the trampoline
emitted an 8-byte memcpy that clobbered 40 bytes of the caller's
48-byte return-area (silent adjacent-record corruption).

Phase 2ℓ.7 adds `try_record_layout` + `field_layout` +
`WitPrimType::RecordAggregate { size, align }` — the extractor
resolves `meta` to (40, 8) → outer `variant_layout` to (48, 8) → the
trampoline emits a bytes-exact 48-byte memcpy.

The socket's `probe(id)` writes a 0xAA fill across all 48 bytes of the
return-area (plus an 8-byte sentinel just past it), calls the
trampoline, then decodes the record and returns a u64 encoding both
disc/payload state and sentinel-integrity. A Phase 2ℓ.6 pre-fix run's
8-byte memcpy would leave offsets 8..48 uninitialized (still 0xAA);
the round-trip driver checks for both the stale-0xAA marker and the
sentinel-clobber marker.

```sh
wac_root=$(mktemp -d)
cp tests/fixtures/wat/9D-plug.wat "$wac_root/plug.wat"
cp tests/fixtures/wat/9D-socket.wat "$wac_root/socket.wat"
cd "$wac_root"
cat > socket.wit <<'WIT'
package local:sock;
interface iface-a {
  record ts {
    seconds: u64,
    nanoseconds: u32,
  }
  record meta {
    kind: u8,
    size: u64,
    ts: option<ts>,
  }
  enum error-code { not-found, invalid }
  stat: func(id: u32) -> result<meta, error-code>;
}
interface iface-b {
  probe: func(id: u32) -> u64;
}
world sock { import iface-a; export iface-b; }
WIT
cat > plug.wit <<'WIT'
package local:sock;
interface iface-a {
  record ts {
    seconds: u64,
    nanoseconds: u32,
  }
  record meta {
    kind: u8,
    size: u64,
    ts: option<ts>,
  }
  enum error-code { not-found, invalid }
  stat: func(id: u32) -> result<meta, error-code>;
}
world plug { export iface-a; }
WIT
wasm-tools component embed --world sock socket.wit socket.wat -o socket.embed.wasm
wasm-tools component new socket.embed.wasm -o socket.wasm
wasm-tools component embed --world plug plug.wit plug.wat -o plug.embed.wasm
wasm-tools component new plug.embed.wasm -o plug.wasm
wac plug --plug plug.wasm socket.wasm -o \
  $OLDPWD/tests/fixtures/wasm/9D-nested-result-record-boundary.wasm
```

## 9E-nested-result-flags-boundary.wasm — sig-typed result<flags, enum> (Phase 2ℓ.7)

Same `wac plug` shape but the INTERNAL boundary carries
`result<perms, error-code>` where `perms` is a 5-flag flags type.
Shape-class match for adopted
`wasi:filesystem/types#[method]descriptor.get-flags`
(`result<descriptor-flags, error-code>` — 7 flags → 1-byte payload) —
the second of the six aggregate fallbacks Phase 2ℓ.6 landing doc §4
called out.

Canonical ABI layout on wasm32:
* `perms` (5 flags, ≤8 bucket) → 1 byte, align 1
* `result<perms, error-code>` → 2 bytes (1-byte disc + 1-byte payload)

Before Phase 2ℓ.7 `defined_to_prim` had no `Flags` arm at all →
the outer result degraded to Aggregate → 8-byte memcpy clobbered
6 bytes past the 2-byte return-area (same silent-corruption class as
the Phase 2ℓ.5 `result<enum, enum>` bug).

Phase 2ℓ.7 adds `flags_size_align` + `WitPrimType::Flags { size, align }`
so `arm_layout` resolves the perms arm to (1, 1) → outer
`variant_layout` to (2, 1) → the trampoline emits an exact 2-byte
memcpy. Socket writes sentinel bytes past the 2-byte return-area and
verifies them after each call — same silent-clobber gate as 9B.

```sh
wac_root=$(mktemp -d)
cp tests/fixtures/wat/9E-plug.wat "$wac_root/plug.wat"
cp tests/fixtures/wat/9E-socket.wat "$wac_root/socket.wat"
cd "$wac_root"
cat > socket.wit <<'WIT'
package local:sock;
interface iface-a {
  flags perms { read, write, exec, sync, mmap }
  enum error-code { denied, not-found }
  get-flags: func(id: u32) -> result<perms, error-code>;
}
interface iface-b {
  encode: func(id: u32) -> u32;
}
world sock { import iface-a; export iface-b; }
WIT
cat > plug.wit <<'WIT'
package local:sock;
interface iface-a {
  flags perms { read, write, exec, sync, mmap }
  enum error-code { denied, not-found }
  get-flags: func(id: u32) -> result<perms, error-code>;
}
world plug { export iface-a; }
WIT
wasm-tools component embed --world sock socket.wit socket.wat -o socket.embed.wasm
wasm-tools component new socket.embed.wasm -o socket.wasm
wasm-tools component embed --world plug plug.wit plug.wat -o plug.embed.wasm
wasm-tools component new plug.embed.wasm -o plug.wasm
wac plug --plug plug.wasm socket.wasm -o \
  $OLDPWD/tests/fixtures/wasm/9E-nested-result-flags-boundary.wasm
```

## 9H-rep-as-handle-boundary.wasm — sig-typed rep-as-handle exporter (Phase 2ℓ.12 V7)

Same `wac plug` shape but the plug's core module emulates wit-bindgen
0.36+'s *rep-as-handle* convention for exported resources: imports
`[resource-new]cell` + `[resource-drop]cell` from the
`[export]local:sock/iface-a` runtime namespace but does NOT import
`[resource-rep]cell` — the compiled export code dereferences the
incoming handle directly as the rep pointer (see wit-bindgen-rust
v0.36.0 `src/interface.rs:207-248`).

Before Phase 2ℓ.12 V7 the sig-typed cross-scope trampoline emitted
`_translateHandle(0, 0, handle, borrow)` which re-minted a slot index
in the target scope's table. The shim's `[method]cell.peek` then
dereferenced that small integer as a pointer → read unmapped low
memory → returned 0 (silent corruption; the wasi-p2 shim analogue
returned `Err(Closed)` on stderr writes → Rust std panicked).

Phase 2ℓ.12 V7 detects the pattern in
`detect_rep_as_handle_scopes` (walks each core module's imports
looking for `[resource-new]X + [resource-drop]X` present without
`[resource-rep]X`) and swaps `_translateHandle` for `_lookupRep(h)`
— reverses the JS-side `_rscTableCreateOwn` slot allocation to
recover the raw rep pointer the shim's method expects.

```sh
wac_root=$(mktemp -d)
cp tests/fixtures/wat/9H-plug.wat "$wac_root/plug.wat"
cp tests/fixtures/wat/9H-socket.wat "$wac_root/socket.wat"
cd "$wac_root"
cat > socket.wit <<'WIT'
package local:sock;
interface iface-a {
  resource cell {
    constructor(init: u32);
    peek: func() -> u32;
  }
}
interface iface-b {
  probe: func(init: u32) -> u32;
}
world sock { import iface-a; export iface-b; }
WIT
cat > plug.wit <<'WIT'
package local:sock;
interface iface-a {
  resource cell {
    constructor(init: u32);
    peek: func() -> u32;
  }
}
world plug { export iface-a; }
WIT
wasm-tools component embed --world sock socket.wit socket.wat -o socket.embed.wasm
wasm-tools component new socket.embed.wasm -o socket.wasm
wasm-tools component embed --world plug plug.wit plug.wat -o plug.embed.wasm
wasm-tools component new plug.embed.wasm -o plug.wasm
wac plug --plug plug.wasm socket.wasm -o \
  $OLDPWD/tests/fixtures/wasm/9H-rep-as-handle-boundary.wasm
```

## 9I-list-return-cross-scope-boundary.wasm — sig-typed result<list<u8>, err-code> (Phase 2ℓ.12 V8)

Same `wac plug` shape but the INTERNAL boundary carries
`result<list<u8>, err-code>` — the exact shape-class
`wasi:io/streams.input-stream.blocking-read` returns (V8 in Phase 2ℓ.11's
diagnosis: p1-adapter's `assert_eq!(data.as_ptr(), ptr)` fired after
the pre-fix 8-byte memcpy left the list header pointing into dstMem).

Before Phase 2ℓ.12 V8 the sig-typed extractor collapsed
`result<list<u8>, err-code>` to `WitPrimType::Aggregate` (arm_layout
returns None for List) and the trampoline emitted an 8-byte header
memcpy — the list ptr remained a dst-memory offset, silent corruption.

Phase 2ℓ.12 V8 adds `WitPrimType::ResultListErr { elem_*, err_*, size,
align, disc_size, payload_off }` and a disc-based dispatch:
* Ok  (disc=0): read (ptr, len) at `dstMem[ret_ptr + payload_off]`,
  alloc `len * elem_size` bytes in srcMem via srcRealloc, copyBytes
  across memories, write (disc=0, new_ptr, len) at src_ret_area.
* Err (disc=1): memcpy the whole `size`-byte variant — err arm is
  memcpy-safe.

The socket's `drain(n)` verifies the caller-facing ptr resolves in
the socket's own memory (sums bytes `[0, 1, ..., n-1]` = `n*(n-1)/2`)
and that sentinel bytes past the 12-byte return-area are untouched.

```sh
wac_root=$(mktemp -d)
cp tests/fixtures/wat/9I-plug.wat "$wac_root/plug.wat"
cp tests/fixtures/wat/9I-socket.wat "$wac_root/socket.wat"
cd "$wac_root"
cat > socket.wit <<'WIT'
package local:sock;
interface iface-a {
  enum err-code { invalid }
  read: func(n: u32) -> result<list<u8>, err-code>;
}
interface iface-b {
  drain: func(n: u32) -> u32;
}
world sock { import iface-a; export iface-b; }
WIT
cat > plug.wit <<'WIT'
package local:sock;
interface iface-a {
  enum err-code { invalid }
  read: func(n: u32) -> result<list<u8>, err-code>;
}
world plug { export iface-a; }
WIT
wasm-tools component embed --world sock socket.wit socket.wat -o socket.embed.wasm
wasm-tools component new socket.embed.wasm -o socket.wasm
wasm-tools component embed --world plug plug.wit plug.wat -o plug.embed.wasm
wasm-tools component new plug.embed.wasm -o plug.wasm
wac plug --plug plug.wasm socket.wasm -o \
  $OLDPWD/tests/fixtures/wasm/9I-list-return-cross-scope-boundary.wasm
```

## 99-jspi-async-import.wasm — JSPI async import (Phase 2k.2)

Direct component-form WAT ([`99-jspi-async-import.wat`](99-jspi-async-import.wat)).
The component-form analog of `tests/jspi/mod.wasm` (which lives outside
`tests/fixtures/wasm/` because tests/jspi.rs drives it through the
plain-wasm `generate` path, not the component-form transpile path).
One world-level freestanding import `async-double(x: u32) -> u32` +
one export `call(x) -> u32` that forwards its argument. Sync-typed on
both sides in WIT — the JS impl is what's actually async. When the
transpile emitter is invoked with `--async-imports=async-double`,
the emitted JS binding wraps the impl in
`new WebAssembly.Suspending(async (...args) => {...})` and the
Phase 2k.2 round-trip test drives it under `WebAssembly.promising`
to prove the wasm frame suspends cleanly and resumes with the
resolved value.

```sh
wasm-tools parse \
  tests/fixtures/wat/99-jspi-async-import.wat \
  -o tests/fixtures/wasm/99-jspi-async-import.wasm
```

## 99-jspi-async-import.asyncify.wasm — pre-asyncified Consumer companion (PR3.5d)

Hand-authored core module ([`99-jspi-async-import-consumer.wat`](99-jspi-async-import-consumer.wat))
that mirrors the Consumer role's runtime expectation: imports arrive
under the `"$root"` namespace (world-level freestanding — the key the
emitted `instantiate()` writes as `_wasmImports["$root"]["async-double"]`).
The transpile-role fixture (`99-jspi-async-import.wasm`) is a
component wrapping a core module that imports `env.async-double`; the
Consumer role does not perform the component-to-core rewrite, so it
needs a core module already in the `$root`-shape.

The .asyncify.wasm variant is the pre-instrumented artifact — the
Consumer/Implementer roles do NOT run `wasm-opt` themselves (that's
`transpile`'s job or the `prepare-asyncify` CLI's — PR3.5c). The
`tests/asyncify/run-consumer.mjs` harness compiles this file and hands
the resulting Module to the emitted `instantiate()`. Checked in so CI
without Binaryen on PATH can still run the round-trip.

Regenerate on Binaryen upgrade (or if the WAT changes):

```sh
wasm-tools parse \
  tests/fixtures/wat/99-jspi-async-import-consumer.wat \
  -o /tmp/consumer-pristine.wasm
wasm-opt --asyncify \
  --pass-arg=asyncify-imports@\$root.async-double \
  /tmp/consumer-pristine.wasm \
  -o tests/fixtures/wasm/99-jspi-async-import.asyncify.wasm
```

The `\$` escapes the shell's variable substitution — the literal
`$root` must reach wasm-opt as-is. Verify the output exports the
five `asyncify_*` intrinsics + `memory` + `call` + `cabi_realloc`
via `wasm-tools print`.

## 92-inline-resource.wasm — inline-defined resource (Phase 2f)

Direct component-form WAT ([`92-inline-resource.wat`](92-inline-resource.wat)).
The component defines a resource type inline (`(type $t (resource
(rep i32) (dtor (func $dtor))))`) rather than importing it, then
canon-lowers `resource.new` / `resource.rep` / `resource.drop`
intrinsics that a driver core module calls. Exercises the Phase 2f
defined-inline path: the emitter synthesises a scope-local
`_rt_inline_root__t0 = _makeResourceTable(0)` binding and routes
each intrinsic to a self-contained JS closure over that table
(rather than to `_wasmImports[ns][[resource-drop]name]` which only
applies to imported resources).

```sh
wasm-tools parse \
  tests/fixtures/wat/92-inline-resource.wat \
  -o tests/fixtures/wasm/92-inline-resource.wasm
```

## 82-imported-resource.wasm — imported resource type

Built via `wasm-tools component embed` + `wasm-tools component new`
from a WIT world + a core-wasm text source. Not committed as WAT
since the source is two files (WIT + core WAT) — recorded here as
a shell fragment for regeneration.

```sh
cat > /tmp/counter.wit <<'WIT'
package local:demo;

interface counter {
  resource session {
    increment: func() -> u32;
  }
}

interface app {
  use counter.{session};
  tick: func(h: borrow<session>) -> u32;
}

world w {
  import counter;
  export app;
}
WIT

cat > /tmp/counter.wat <<'WAT'
(module
  (import "local:demo/counter" "[method]session.increment" (func $inc (param i32) (result i32)))
  (import "local:demo/counter" "[resource-drop]session"    (func $drop (param i32)))
  (memory (export "memory") 1)
  (func (export "local:demo/app#tick") (param i32) (result i32)
    local.get 0
    call $inc)
)
WAT

wasm-tools component embed --world w /tmp/counter.wit /tmp/counter.wat \
  -o /tmp/counter.embed.wasm

wasm-tools component new /tmp/counter.embed.wasm \
  -o tests/fixtures/wasm/82-imported-resource.wasm
```

## A0-multi-inst-core.wasm — multi-inst same core module (walk-correctness #3)

Direct component-form WAT ([`A0-multi-inst-core.wat`](A0-multi-inst-core.wat)).
Baseline of the multi-activation family: SAME core module `$app` is
instantiated twice at root, each with a distinct env-bag backing a
distinct freestanding root-level import (`log-a` / `log-b`). The
existing per-`local_core_inst_idx` map key already disambiguates the
reverse walk here — no fix required — but the fixture is committed
alongside A1/A2 to cover the core-side branch (versus the nested-
component-side multi-activation A1/A2 exercise).

```sh
wasm-tools parse \
  tests/fixtures/wat/A0-multi-inst-core.wat \
  -o tests/fixtures/wasm/A0-multi-inst-core.wasm
```

## A1-multi-inst-nested.wasm — multi-inst same nested component (walk-correctness #3)

Direct component-form WAT ([`A1-multi-inst-nested.wat`](A1-multi-inst-nested.wat)).
Root defines a nested component `$inner` whose core module imports
`(host, log)`. Root instantiates `$inner` TWICE with two different
instance-typed root imports (`local:demo/log-sync`, `local:demo/log-async`)
bound to the nested `host` arg. This produces two
`ComponentInstance::Instantiate` records at root, both with
`nested_path == [0]`, with different arg bags — the exact shape the
reverse walk collapsed to a single answer before this stream. The
`multi_inst_nested_A1_returns_union` test in
`tests/wiring_reverse_lookup.rs` asserts the walk returns BOTH
candidate WIT surfaces.

```sh
wasm-tools parse \
  tests/fixtures/wat/A1-multi-inst-nested.wat \
  -o tests/fixtures/wasm/A1-multi-inst-nested.wasm
```

## A2-multi-inst-nested-async.wasm — multi-inst nested + async allow-list (walk-correctness #3)

Direct component-form WAT ([`A2-multi-inst-nested-async.wat`](A2-multi-inst-nested-async.wat)).
Structural sibling of A1, but the second activation's `host` arg is
a freestanding root-level import named `log-async` (wrapped into a
component-instance-from-exports). `--async-imports=log-async` uses
the world-freestanding grammar (per
`src/emit/async_imports.rs::AsyncImports::from_specs`) so the matcher
matches the `($root, "log-async")` terminal reached only via the
second activation. Without the reverse-walk widen the first
activation's sync surface is the sole candidate the matcher sees;
with the widen `host.log` correctly opts into the Asyncify allow-list.

```sh
wasm-tools parse \
  tests/fixtures/wat/A2-multi-inst-nested-async.wat \
  -o tests/fixtures/wasm/A2-multi-inst-nested-async.wasm
```

## A4-pr4-multi-instance-async.wasm — canonical PR 4 multi-instance transpile fixture (batch 69)

Direct component-form WAT ([`A4-pr4-multi-instance-async.wat`](A4-pr4-multi-instance-async.wat)).
Structural sibling of A0: SAME core module `$app` instantiated twice,
each with a distinct env-bag backing `log-a` / `log-b`. What A0
lacks and A4 provides is transpile-role coverage under
`--async-imports=log-a,log-b`: `log-a` reaches the primary
core-instance (global ci 0) and emits `_driver.suspend(...)` via the
batch-64 §D5 alias; `log-b` reaches the non-primary (global ci 1) and
emits `_drivers[1].suspend(...)` via
`SuspendSite::PerInstanceDriver`. The snapshot at
`tests/expected/A4-pr4-multi-instance-async/root.mjs` locks the
whole PR 4 shape (`_drivers[]` array + per-instance `bindInstance`
loop + D5 alias + differentiated non-primary wrap site) end-to-end.
No multi-consumer WIT imports — batch 68's fail-loud bail is NOT
triggered.

```sh
wasm-tools parse \
  tests/fixtures/wat/A4-pr4-multi-instance-async.wat \
  -o tests/fixtures/wasm/A4-pr4-multi-instance-async.wasm
```
