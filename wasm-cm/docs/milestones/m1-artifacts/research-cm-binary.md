# WasmCM Decoder Coverage Checklist — Component Model Binary Format

Source: `design/mvp/Binary.md` (upstream `main`). Gating legend: 🪙 = values/start (deferred v0.1); 🔀 = async (deferred); 🧵 = threads (deferred); 🧵② = shared-everything threads (deferred); 📝 = error-context (deferred); 🗺️ = map (deferred); 🔧 = fixed-length list.

## Preamble (Binary.md → *Component Definitions*)
- `magic` = `0x00 0x61 0x73 0x6D` — must match.
- `version` = `0x0d 0x00` — pre-standard; the decoder must accept this and reject Core `0x01 0x00 0x00 0x00`.
- `layer` = `0x01 0x00` — discriminates component from core module in first 8 bytes.

## Top-Level Sections (Binary.md → *Component Definitions*)
Each section is a Core-style `section_N(payload)` with LEB128 size prefix. Sections may appear in any order and any (including zero) count except where noted; multiple sections of the same id are permitted and their vectors are concatenated (per `flatten(s*)`).

- **id 0 — custom** — `core:custom`; ignored except for `name` custom subsection; may appear anywhere, any number of times; produces nothing.
- **id 1 — core module** — payload is a single `core:module` (raw core bytes); once per occurrence; produces one entry in the *core module* index space; embedded module bytes must be scanned only enough to skip.
- **id 2 — core instance** — `vec(core:instance)`; each `core:instanceexpr` is either `0x00 moduleidx vec(core:instantiatearg)` (instantiate) or `0x01 vec(core:inlineexport)` (bag-of-exports); `core:instantiatearg` = `core:name 0x12 instanceidx`; produces *core instance* entries; references *core module* and *core instance* index spaces.
- **id 3 — core type** — `vec(core:type)`; each is a `core:deftype`, one of: `core:rectype` (Wasm 3.0 GC form), `0x00 0x50 vec(core:typeidx) core:comptype` (non-final sub; note the `0x00` prefix disambiguating from `core:moduletype`), or `core:moduletype` = `0x50 vec(core:moduledecl)`. `core:moduledecl` variants: `0x00 core:import`, `0x01 core:type`, `0x02 core:alias` (only `0x10 0x01 ct idx` = outer type alias), `0x03 core:exportdecl`. Produces *core type* entries.
- **id 4 — component** — payload is a nested `<component>` (recursive); once per occurrence; produces one *component* entry; decoder must recurse.
- **id 5 — component instance** — `vec(instance)`; each `instanceexpr` is `0x00 componentidx vec(instantiatearg)` or `0x01 vec(inlineexport)`; `instantiatearg` = `name sortidx`; `inlineexport` = `nameattributes sortidx`; produces *instance* entries.
- **id 6 — alias** — `vec(alias)`; three flavors below.
- **id 7 — type** — `vec(type)`; each is a `deftype`; enumerated below.
- **id 8 — canon** — `vec(canon)`; enumerated below.
- **id 9 — start** — single `start` record; 🪙 gated — decoder must recognize opcode header and emit "unsupported" if v0.1.
- **id 10 — import** — `vec(import)`; each is `nameattributes externtype`; introduces indices per `externtype`'s sort.
- **id 11 — export** — `vec(export)`; each is `nameattributes sortidx externtype?` (optional ascribed type); introduces a new index in the referenced sort.
- **id 12 — value** — `vec(value)`; 🪙 gated — recognize and reject in v0.1.

`sort` byte set (Binary.md → *Instance Definitions*): `0x00 core:sort` (nested: 0x00 func / 0x01 table / 0x02 memory / 0x03 global / 0x04 tag / 0x10 type / 0x11 module / 0x12 instance), `0x01 func`, `0x02 value` 🪙, `0x03 type`, `0x04 component`, `0x05 instance`.

## Alias Section (id 6, Binary.md → *Alias Definitions*)
Each `alias` = `sort` byte(s) followed by one of:
- **`0x00` export alias** — `instanceidx name`; validated: `instance` exports `n` with matching sort. Applies to component-level sorts.
- **`0x01` core-export alias** — `core:instanceidx core:name`; extracts from a *core* instance.
- **`0x02` outer alias** — `ct:u32 idx:u32`; only allowed for `outeraliassort` (`core type`, `type`, `module`, `component`). `ct` counts enclosing scopes outward (0 = current).

All aliases introduce a new index in the aliased sort's index space.

## Type Section (id 7, Binary.md → *Type Definitions*)

### `deftype` top-level variants
Each `type` entry decodes to one of: `defvaltype`, `functype`, `componenttype`, `instancetype`, `resourcetype`. First byte discriminates (negative-SLEB128 scheme; positives are typeidx references inside `valtype`).

### `primvaltype` wire tags (single byte, SLEB128 negatives)
- `0x7f` bool · `0x7e` s8 · `0x7d` u8 · `0x7c` s16 · `0x7b` u16 · `0x7a` s32 · `0x79` u32 · `0x78` s64 · `0x77` u64 · `0x76` f32 · `0x75` f64 · `0x74` char · `0x73` string
- `0x64` **error-context** 📝 — recognize, defer.

### `defvaltype` compound wire tags
- `0x72` **record** — `vec(labelvaltype)` (must be non-empty). `labelvaltype` = `labellit valtype`.
- `0x71` **variant** — `vec(case)`; `case` = `labellit valtype? 0x00` (trailing `0x00` reserved for future optional refinement immediate).
- `0x70` **list** (variable) — `valtype`.
- `0x67` **list N** (fixed-length) 🔧 — `valtype u32` (len > 0). Recognize; may be behind flag.
- `0x6f` **tuple** — `vec(valtype)` (non-empty).
- `0x6e` **flags** — `vec(labellit)` (1..=32 labels).
- `0x6d` **enum** — `vec(labellit)` (non-empty).
- `0x6b` **option** — `valtype`.
- `0x6a` **result** — `valtype?` `valtype?` (two independent optionals for ok/err).
- `0x69` **own** — `typeidx` (must resolve to a resource).
- `0x68` **borrow** — `typeidx` (must resolve to a resource).
- `0x66` **stream** 🔀 — `valtype?`; defer.
- `0x65` **future** 🔀 — `valtype?`; defer.
- `0x63` **map** 🗺️ — `valtype valtype`; defer.

Support machinery: `<T>?` = `0x00` absent / `0x01 T` present; `valtype` = `typeidx` (positive SLEB128) or a `primvaltype`; `labellit` = length-prefixed UTF-8 label.

### Non-value `deftype` variants
- `0x40` **functype** — `paramlist resultlist`. `paramlist` = `vec(labelvaltype)`. `resultlist` = `0x00 valtype` (single result) | `0x01 0x00` (no results).
- `0x43` **async functype** 🔀 — same shape; defer.
- `0x41` **componenttype** — `vec(componentdecl)`. `componentdecl` = `0x03 importdecl` OR any `instancedecl`.
- `0x42` **instancetype** — `vec(instancedecl)`. `instancedecl` = `0x00 core:type`, `0x01 type`, `0x02 alias`, `0x04 exportdecl`.
- `0x3f` **resourcetype** — `valtype core:funcidx?` (rep type + optional destructor `[i32] -> []`).

### `externtype` (used in importdecl/exportdecl and inferred from `sortidx`)
- `0x00 0x11 core:typeidx` → core module type.
- `0x01 typeidx` → func.
- `0x02 valuebound` → value 🪙 (defer). `valuebound` = `0x00 valueidx` (eq) | `0x01 valtype` (direct).
- `0x03 typebound` → type. `typebound` = `0x00 typeidx` (eq) | `0x01` (sub resource).
- `0x04 typeidx` → component.
- `0x05 typeidx` → instance.

`importdecl` = `nameattributes externtype`; `exportdecl` = `nameattributes externtype`.

## Canon Section (id 8, Binary.md → *Canonical Definitions*)

Each `canon` begins with a discriminant byte. The core (v0.1) built-ins:
- `0x00 0x00 core:funcidx opts typeidx` — **lift** (second `0x00` is the `func` sort tag).
- `0x01 0x00 funcidx opts` — **lower**.
- `0x02 typeidx` — **resource.new**.
- `0x03 typeidx` — **resource.drop**.
- `0x04 typeidx` — **resource.rep**.

Every other tag below must be recognized and rejected with a clean "unsupported feature (deferred)" error:

Async / task / context / subtask (🔀):
- `0x08` backpressure.set (🔀✕ removed) · `0x24` backpressure.inc · `0x25` backpressure.dec
- `0x09 resultlist opts` task.return · `0x05` task.cancel
- `0x0a valtype u32` context.get · `0x0b valtype u32` context.set
- `0x06 async?` subtask.cancel · `0x0d` subtask.drop

Streams / futures (🔀):
- `0x0e t` stream.new · `0x0f t opts` stream.read · `0x10 t opts` stream.write
- `0x11 t async?` stream.cancel-read · `0x12 t async?` stream.cancel-write
- `0x13 t` stream.drop-readable · `0x14 t` stream.drop-writable
- `0x15 t` future.new · `0x16 t opts` future.read · `0x17 t opts` future.write
- `0x18 t async?` future.cancel-read · `0x19 t async?` future.cancel-write
- `0x1a t` future.drop-readable · `0x1b t` future.drop-writable

Error-context (📝): `0x1c opts` error-context.new · `0x1d opts` error-context.debug-message · `0x1e` error-context.drop.

Waitables (🔀): `0x1f` waitable-set.new · `0x20 cancel? core:memidx` waitable-set.wait · `0x21 cancel? core:memidx` waitable-set.poll · `0x22` waitable-set.drop · `0x23` waitable.join.

Threads (🧵): `0x26` thread.index · `0x27 typeidx core:tableidx` thread.new-indirect · `0x28` thread.resume-later · `0x29 cancel?` thread.suspend · `0x0c cancel?` thread.yield (note: 🔀 not 🧵) · `0x2a..0x2d cancel?` thread.{suspend,yield}-then-{resume,promote}.

Shared-everything threads (🧵②): `0x40 sh? typeidx` thread.spawn-ref · `0x41 sh? typeidx core:tableidx` thread.spawn-indirect · `0x42 sh?` thread.available-parallelism.

Helper immediates:
- `async?` = `0x00` absent | `0x01` async.
- `cancel?` = `0x00` absent | `0x01` cancellable.
- `sh?` = `0x00` absent | `0x01` shared 🧵②.
- `opts` = `vec(canonopt)`; validated no-duplicates/no-conflict.

`canonopt` tags:
- `0x00` string-encoding=utf8 (default) · `0x01` utf16 · `0x02` latin1+utf16
- `0x03 core:memidx` (memory) · `0x04 core:funcidx` (realloc) · `0x05 core:funcidx` (post-return)
- `0x06` async 🔀 · `0x07 core:funcidx` (callback) 🔀 — recognize, defer.

## Start Section (id 9, Binary.md → *🪙 Start Definitions*) 🪙
- Shape: `funcidx vec(valueidx) u32` (result arity). Recognize header and reject in v0.1. Also drives value-consumption bookkeeping which v0.1 does not implement.

## Import Section (id 10) & Export Section (id 11) (Binary.md → *Import and Export Definitions*)

- `import` = `nameattributes externtype`. Externdesc variants are the six `externtype` cases above; the sort of the introduced index is inferred from the `externtype` discriminant.
- `export` = `nameattributes sortidx externtype?`. Trailing `externtype?` is the optional ascribed/narrower type (encoded via the `<T>?` `0x00`/`0x01` prefix).

`nameattributes` prefix byte:
- `0x00 len externname` — plain form.
- `0x01 len externname` — redundant alt form (to be merged pre-1.0; decoder must accept both).
- `0x02 len externname vec(attribute)` 🏷️/🔗 — attributed form. `attribute` tags: `0x00 len interfacename` = `implements` 🏷️ · `0x01 len semversuffix` = `versionsuffix` 🔗 · `0x02 name` = `external-id` 🏷️. Each kind may appear at most once.

`externname` grammar (plainname, interfacename etc.) is defined in Explainer.md → *Import and Export Definitions*; the decoder needs the byte-level length-prefixed UTF-8 and lightweight structural checks (constructor/method/static prefixes, semver parsing) only for validation-level errors.

## Value Section (id 12) 🪙
- `value` = `valtype u32 val(t)` where `u32` is byte-length of the encoded value.
- Per-type `val` productions: bool (`0x00`/`0x01`); fixed-width ints/floats (with canonical NaN encodings for f32/f64); char (raw UTF-8 bytes); string (`core:name`); typeidx redirect; record (juxtaposed field values); variant (`u32` case index + optional payload); list (`vec`); tuple; flags (`ceil(N/8)` bytes, LSB-first); enum (`u32`); option (`0x00`/`0x01 v`); result variants (four shapes depending on ok/err presence).
- v0.1: recognize the section, decode `valtype` + `len`, then skip `len` bytes; emit unsupported.

## Name Custom Section (Binary.md → *Name Section*)
- Custom section whose `name` = `"component-name"`.
- Subsection framing `namesubsection_N(B)` = `byte size B`.
- Subsections: `0` = `componentnamesubsec` (a single `name` = the component name); `1` = `sortnamesubsec` = `sort namemap`; `namemap` = `vec(nameassoc)`; `nameassoc` = `u32 name`. Each sort appears at most once. Invalidity is non-fatal — the decoder must tolerate malformed name sections.

## Cross-Cutting Decoder Obligations
- **LEB128** unsigned/signed decoders for all `u32`/`s32`/`s64` etc. (`core:u32`, `core:s16`…).
- **`vec(T)`**: `u32` count then `T` repeated.
- **`<T>?`**: `0x00` absent / `0x01 T` present — used for optional value types, ascribed externtype, resource dtor.
- **Negative-SLEB128 type opcodes**: everything from `0x40` down through `0x73`, `0x74`… is a single-byte type discriminant; positive SLEB128 in `valtype` position is a `typeidx`.
- **Index-space bookkeeping**: incrementally maintain 10 spaces — core (func/table/memory/global/tag/type/module/instance) plus component (func/value/type/component/instance) — because imports, aliases, canon, start and instance instantiation all introduce entries.
- **Scope stack**: nested components and `componenttype`/`instancetype` bodies push a fresh (initially empty) type index space; outer aliases traverse it.
- **Recursive descent**: section 4 (nested component) and section 1 (nested core module) require re-entering the top-level state machine.
- **Gated-feature guard**: any 🪙/🔀/🧵/🧵②/📝/🗺️/🔧 tag listed above must be recognized structurally (so the decoder can skip the correct number of bytes and report a clean "unsupported in v0.1" error rather than a byte-level parse failure).