# Runtime-guest byte-frame codec vs. DuckLink WIT — gap report

## Preamble

Elena-wasm's `@wasmos/dataset-ducklink` browser boot is planned to move off
`jco` + `wasi-polyfill` and onto `wit-js-bindgen` consumer bindings that
feed into `@tegmentum/wasmos-browser`'s runtime-guest driver. The driver
speaks the wasm-cm `wasmcm-runtime-guest` crate's own tagged byte-frame
codec (not the WIT canonical ABI); the tagged frames cross the wasm
boundary through `wasmcm_call_export_v2` / `wasmcm_dispatch_host_func` /
etc.

The prior W1 investigation (task `a7f864d4`) observed that the only
end-to-end reference — the `wit-js-bindgen` `form-recovery` demo —
hand-implements a codec that covers exactly seven tags
(`BOOL, U8, U32, STRING, LIST, RESULT, ENUM`), the minimum its component
uses. That raised the follow-on question this document answers:

> Does the wasm-cm runtime-guest byte-frame codec, as it stands today, have
> wire-format tags sufficient to represent every WIT type constructor that
> DuckLink's `duckdb:component/database` world + its WASI imports use? Or
> does the codec need extension (which would push the `wit-js-bindgen`
> `--role runtime-guest` landing from a medium-effort elena-wasm-side job
> into a cross-repo job requiring changes in `~/git/wasm-cm/`)?

Read-only investigation. No source is modified in wasm-cm, DuckLink,
wit-js-bindgen, or elena-wasm packages.

## What the wasm-cm runtime-guest codec supports today

Source of truth: `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs`
(the tag table at lines 25–49 and the constants at lines 66–115). Every
tag has both an `encode_value` arm (`codec.rs:180–342`) and a
`decode_value` arm (`codec.rs:387–491`). The in-crate
`ComponentValue` enum backing the codec is at
`~/git/wasm-cm/crates/wasmcm-canonical/src/value.rs:38–156`.

Frame envelope: `[u32 total_bytes][u32 count][encoded_value * count]`
(`codec.rs:15–21`). Per-value shape: `[u32 tag][payload]`.

| Tag | Name       | Wire payload                                                         | Status      | Ref |
|----:|------------|----------------------------------------------------------------------|-------------|-----|
|   0 | `Bool`     | `u8 (0|1)`                                                           | implemented | `codec.rs:66,182,390` |
|   1 | `S8`       | `i8`                                                                 | implemented | `codec.rs:68,187,396` |
|   2 | `U8`       | `u8`                                                                 | implemented | `codec.rs:70,192,397` |
|   3 | `S16`      | `i16 LE`                                                             | implemented | `codec.rs:72,195,398` |
|   4 | `U16`      | `u16 LE`                                                             | implemented | `codec.rs:74,199,399` |
|   5 | `S32`      | `i32 LE`                                                             | implemented | `codec.rs:76,203,400` |
|   6 | `U32`      | `u32 LE`                                                             | implemented | `codec.rs:78,207,401` |
|   7 | `S64`      | `i64 LE`                                                             | implemented | `codec.rs:80,211,402` |
|   8 | `U64`      | `u64 LE`                                                             | implemented | `codec.rs:82,215,403` |
|   9 | `F32`      | `u32 bits LE` (NaN payload preserved)                                | implemented | `codec.rs:84,219,404` |
|  10 | `F64`      | `u64 bits LE` (NaN payload preserved)                                | implemented | `codec.rs:86,223,405` |
|  11 | `Char`     | `u32 codepoint LE`                                                   | implemented | `codec.rs:88,227,406` |
|  12 | `String`   | `u32 byte_len LE, u8 * byte_len`                                     | implemented | `codec.rs:90,231,411` |
|  13 | `List`     | `u32 count LE, encoded_value * count`                                | implemented | `codec.rs:92,235,412` |
|  14 | `Record`   | `u32 field_count LE, {u32 name_len, name_bytes, encoded_value} * n`  | implemented | `codec.rs:94,242,420` |
|  15 | `Tuple`    | `u32 count LE, encoded_value * count`                                | implemented | `codec.rs:96,250,430` |
|  16 | `Variant`  | `u32 case_index LE, u32 name_len, name_bytes, u8 has_payload, val?`  | implemented | `codec.rs:98,257,438` |
|  17 | `Option`   | `u8 has_value, encoded_value?`                                       | implemented | `codec.rs:100,273,453` |
|  18 | `Result`   | `u8 is_ok, u8 has_payload, encoded_value?`                           | implemented | `codec.rs:102,283,458` |
|  19 | `Flags`    | `u32 label_count LE, {u32 len, u8 * len} * label_count`              | implemented | `codec.rs:104,308,472` |
|  20 | `Enum`     | `u32 case_index LE, u32 name_len, name_bytes`                        | implemented | `codec.rs:106,315,480` |
|  21 | `Own`      | `u32 handle LE`                                                      | implemented | `codec.rs:108,320,485` |
|  22 | `Borrow`   | `u32 handle LE`                                                      | implemented | `codec.rs:110,324,486` |
|  23 | `Stream`   | `u32 handle LE` (Path B minimal; element type out-of-band)           | implemented | `codec.rs:113,328,487` |
|  24 | `Future`   | `u32 handle LE` (Path B minimal; element type out-of-band)           | implemented | `codec.rs:115,332,488` |

**Version notes.** There is no separate `v1` and `v2` codec — the tag
table above is the singular wire format. The suffix on
`wasmcm_call_export_v2` refers to the C-ABI envelope (adds an
`out_err_ptr` slot), not the value codec (`exports.rs:361–373`). The
legacy `wasmcm_call_export` v1 shim only encodes scalars and returns 0
for aggregates (`exports.rs:310–358`); v2 uses `codec::encode_frame` /
`codec::decode_frame` end-to-end (`exports.rs:905–911, 981–997`).

**Absent tags.** None. Every `ComponentValue` variant in
`wasmcm_canonical::value` (`value.rs:38–156`) has a corresponding wire
tag. The `_ =>` guard at `codec.rs:338–341` writes `u32::MAX` so a
future arm added to `ComponentValue` fails closed rather than silently
miscoding; the decoder rejects the same shape with
`CodecError::UnknownTag` (`codec.rs:489`).

**Caveats on Stream/Future.** The `Stream(u32)` / `Future(u32)`
arms exist and round-trip through the codec, but the element type `T`
is deliberately NOT carried on the wire (`value.rs:139–155`,
per `docs/decisions.md#d-003` — "Path B minimal"). A general
`stream<T>` / `future<T>` lift that in-lines element data on the wire
is a later generalisation. DuckLink does not use the `stream<T>` /
`future<T>` WIT keywords anywhere (see next section), so this caveat
does not bite here.

**Reference-demo tag coverage (informational).** The `form-recovery`
demo's hand-rolled JS mirror covers exactly
`BOOL(0) / U8(2) / U32(6) / STRING(12) / LIST(13) / RESULT(18) / ENUM(20)`
(`~/git/wit-js-bindgen/examples/wasmos-browser/form-recovery/main.mjs:76–82,
107–155, 177–232`) — the seven tags that component's exports need. The
`smoke-package` demo only asserts driver-shape presence
(`~/git/wit-js-bindgen/examples/wasmos-browser/smoke-package/main.mjs`),
and the Node-lane `wasmos-embedder` harness only exchanges a single
`U64(8)` value via `encodeSingleU64Frame`
(`~/git/wit-js-bindgen/examples/wasmos-embedder/src/embedder-callbacks-impl.mjs:29–32,
57–69`). The `HOST_VT_*` numbering in
`~/git/wit-js-bindgen/examples/wasmos-embedder/src/transport-impl.mjs:82–88`
is a distinct core-Wasm value-type tagging used at the host-imports
transport layer — NOT the component-value codec — and is out of scope
for this gap analysis.

## What DuckLink actually uses

Source of truth: `~/git/ducklink/wit/core/duckdb-core.wit` plus its
transitive `use` set under `~/git/ducklink/wit/core/wit/deps/`. The
world header is at `duckdb-core.wit:165–182`:

```
world libduckdb {
    import wasi:cli/environment@0.2.6;
    import wasi:cli/stdout@0.2.6;
    import wasi:cli/stderr@0.2.6;
    import wasi:filesystem/preopens@0.2.6;
    import wasi:filesystem/types@0.2.6;
    import wasi:io/streams@0.2.6;
    import host-extension-loader;
    import extension-loader-hooks;
    import duckdb:extension/callback-dispatch@5.0.0;
    import tvm:memory/manager@0.1.0;
    import tvm:memory/bytes@0.1.0;

    export database;
    export duckdb:extension/config@5.0.0;
    export duckdb:extension/logging@5.0.0;
    export duckdb:extension/runtime@5.0.0;
}
```

Every WIT type constructor referenced across the export + import surface
(with representative sites and rough usage weight):

| Constructor      | Representative site(s)                                                                                                                                                                                                                                                                                                     | Uses (rough) |
|------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|-------------:|
| `bool`           | `duckvalue.boolean` (`types.wit:155`), `column.boolean(list<bool>)` (`column-types.wit:69`), `invokeinfo.iswindow` (`types.wit:188`), `poll.pollable.ready` (`poll.wit:15`), `register-extension -> result<bool,_>` (`duckdb-core.wit:58`), config `get-bool` (`config.wit:11`)                                          | many         |
| `u8`             | `list<u8>` (Arrow bytes, blob, HTTP body, TVM `bytes.read/write`, validity bitmap `colvec.validity`) — `duckdb-core.wit:56, 63, 65, 66, 89, 91`, `types.wit:160`, `column-types.wit:54–56, 113`, `tvm.wit:33–35`; also `decimalshape.width/scale` u8 (`types.wit:13–14, 73–74`)                                          | very many    |
| `u16`            | `ui-response.status` (`duckdb-core.wit:63`), `tvm.handle.region-id/generation` (`tvm.wit:13`), `tvm.region-info.id/generation` (`tvm.wit:15`), `column.uint16(list<u16>)` (`column-types.wit:78`)                                                                                                                        | few          |
| `u32`            | `callback-handle` fields (`duckdb-core.wit:90`, `types` scalar/table/aggregate/cast registrations via runtime.wit constructors `runtime.wit:9,14,19,24,29`, `duckdb-core.wit:105–150`), `column.uint32(list<u32>)`, `array-column.size` (`column-types.wit:56`), `tvm.handle.offset` (`tvm.wit:13`), `poll.poll -> list<u32>` (`poll.wit:46`) | many         |
| `u64`            | `duckvalue.uint64`, `decimalvalue.lower/upper`, `hugeintvalue.lower`, `uhugeintvalue.lower/upper`, `uuidvalue.hi/lo`, `column.uint64(list<u64>)`, `invokeinfo.rowindex: option<u64>`, wasi:io/streams `read/skip len: u64`, config `get-u64`                                                                             | many         |
| `s8`             | `duckvalue.int8`, `column.int8(list<s8>)`                                                                                                                                                                                                                                                                                | few          |
| `s16`            | `duckvalue.int16`, `column.int16(list<s16>)`                                                                                                                                                                                                                                                                             | few          |
| `s32`            | `duckvalue.int32/date`, `intervalvalue.months/days`, `column.int32/date`                                                                                                                                                                                                                                                 | many         |
| `s64`            | `duckvalue.int64/timestamp/time/timestamptz`, `intervalvalue.micros`, `hugeintvalue.upper`, `column.int64/timestamp/time/timestamptz`, config `get-i64`                                                                                                                                                                  | many         |
| `f32`            | `duckvalue.float32`, `column.float32(list<f32>)`                                                                                                                                                                                                                                                                         | few          |
| `f64`            | `duckvalue.float64`, `column.float64(list<f64>)`, config `get-f64`                                                                                                                                                                                                                                                       | few          |
| `char`           | *(NOT used anywhere in the DuckLink or WASI import surface)*                                                                                                                                                                                                                                                             | 0            |
| `string`         | Every SQL path, extension name, path/host arg, table names, JSON escape hatch (`types.wit` throughout, `duckdb-core.wit:49–66, 86–90`, wasi `environment.get-environment/arguments/initial-cwd`, `preopens.get-directories`, `wasi:filesystem/types.descriptor.*` many)                                                  | very many    |
| `list<T>`        | `list<duckvalue>` rows/args, `list<u8>` blob/bytes, `list<string>`, `list<capabilitykind>`, `list<columndef>`, `list<colvec>`, `list<borrow<pollable>>` (`poll.wit:46`), `list<tuple<...>>` — literally on every non-trivial signature                                                                                    | very many    |
| `record`         | `column-descriptor`, `query-result`, `extension-info`, `ui-response`, `decimalshape`, `decimalvalue`, `hugeintvalue`, `uhugeintvalue`, `intervalvalue`, `uuidvalue`, `complexvalue`, `funcarg`, `funcopts`, `columndef`, `extopts`, `invokeinfo`, `logfield`, `loadresult`, `nested-column`, `map-column`, `array-column`, `colvec`, plus every WASI + TVM record | many         |
| `tuple<...>`     | `list<tuple<string, string>>` (open-with-config args, `duckdb-core.wit:50`; `environment.get-environment`, `environment.wit:12`), `list<tuple<descriptor, string>>` (`preopens.get-directories`, `preopens.wit:10`)                                                                                                       | few          |
| `variant`        | `logicaltype` 24 arms (`types.wit:39–65`), `duckvalue` 25 arms (`types.wit:153–181`), `duckerror` 5 arms (`types.wit:191–197`), `configerror` 4 arms (`types.wit:199–204`), `column` 27 arms (`column-types.wit:68–100`), `capability` 5 arms (`runtime.wit:77–83`), wasi:io/streams `stream-error` (`streams.wit:17–29`), wasi:filesystem/types `new-timestamp` (`types.wit:161`), tvm `tvm-error` (`tvm.wit:17–20`) | many         |
| `option<T>`      | `option<string>`, `option<u64>`, `option<duckvalue>`, `option<list<row>>`, `option<list<u8>>`, `option<ui-response>`, `option<capability>`, `option<funcopts>`, `option<extopts>` — pervasive on fallible reads and nullable inputs                                                                                       | very many    |
| `result<T,E>`    | Every fallible function: `result<connection, string>`, `result<query-result, duckerror>`, `result<colvec, duckerror>` (hot path), `result<u64, stream-error>`, `result<handle, tvm-error>`, `result<option<T>, configerror>`                                                                                              | very many    |
| `flags`          | `funcflags { deterministic, commutative, stateless, sideeffecting, deprecated }` (`types.wit:129–135`); wasi:filesystem/types `descriptor-flags` / `path-flags` / `open-flags` (`types.wit:65, 136, 144`)                                                                                                                | few          |
| `enum`           | `capabilitykind` (`types.wit:225–233`), `loglevel` (`types.wit:206–212`), wasi:filesystem/types `descriptor-type` / `error-code` / `advice` (`types.wit:41, 184, 263`), tvm `region-kind` / `residency` (`tvm.wit:9–11`)                                                                                                 | several      |
| `resource` decl. | `connection`, `result-stream`, `prepared-statement`, `appender` (`duckdb-core.wit:27–47`); `scalar/table/aggregate/pragma/cast-callback`, `scalar/table/aggregate/pragma/macro-registry` (`runtime.wit:8–75`); wasi:io/error `error`, wasi:io/streams `input-stream`/`output-stream`, wasi:io/poll `pollable`, wasi:filesystem/types `descriptor`, `directory-entry-stream` | many         |
| `own<T>`         | Every returned resource: `-> result<connection, string>`, `-> result<result-stream, _>`, `-> result<prepared-statement, _>`, `-> result<appender, _>`, `get-stdout/stderr/stdin -> output-stream/input-stream`, `preopens.get-directories -> list<tuple<descriptor, string>>`                                             | many         |
| `borrow<T>`      | `borrow<connection>` on every DB call after open (`duckdb-core.wit:52–57, 87`), `borrow<input-stream>` on `streams.splice/blocking-splice` (`streams.wit:272, 285`), `borrow<pollable>` in `poll.poll` (`poll.wit:46`)                                                                                                    | many         |
| `stream<T>`      | *(NOT used — wasi:io/streams uses the `input-stream` / `output-stream` **resources**, not the WIT `stream<T>` type constructor)*                                                                                                                                                                                          | 0            |
| `future<T>`      | *(NOT used anywhere in the DuckLink or WASI import surface)*                                                                                                                                                                                                                                                             | 0            |

## The gap

### (A) Fully supported

Codec has a wire tag, `wasmcm-runtime-guest` recognises it in both
`encode_value` and `decode_value` arms, and the tag can be emitted /
consumed today by any bridging layer:

- `bool` — TAG_BOOL (0)
- `s8` / `u8` / `s16` / `u16` / `s32` / `u32` / `s64` / `u64` — TAG_S8..TAG_U64 (1–8)
- `f32` / `f64` — TAG_F32, TAG_F64 (9, 10)
- `string` — TAG_STRING (12)
- `list<T>` — TAG_LIST (13) — recursive dispatch to element `encode_value`
- `record { … }` — TAG_RECORD (14) — self-describing (field names on the wire)
- `tuple<…>` — TAG_TUPLE (15)
- `variant { … }` — TAG_VARIANT (16) — self-describing (case label + index on the wire)
- `option<T>` — TAG_OPTION (17)
- `result<T, E>` — TAG_RESULT (18)
- `flags { … }` — TAG_FLAGS (19) — set-of-labels wire (label names on the wire)
- `enum { … }` — TAG_ENUM (20) — self-describing (case label + index on the wire)
- `own<T>` — TAG_OWN (21) — u32 handle only
- `borrow<T>` — TAG_BORROW (22) — u32 handle only

This is every distinct type constructor DuckLink actually uses. The
codec is a strict superset of DuckLink's WIT type surface.

### (B) Straightforward extension

None. The codec has no missing tag or reserved-but-unimplemented arm
that DuckLink's WIT surface would exercise. The
`Stream(u32)` / `Future(u32)` arms (TAG_STREAM 23, TAG_FUTURE 24)
are the only Path-B-minimal arms in the codec, and DuckLink does not
use the WIT `stream<T>` / `future<T>` type constructors — wasi:io
represents I/O bytestreams as **resources** (`input-stream`,
`output-stream`), which lift as `own<T>` / `borrow<T>` through the
already-implemented handle arms.

### (C) Missing entirely

None. There is no DuckLink type constructor for which
`wasmcm_canonical::ComponentValue` lacks an enum variant, and every
variant has an implemented codec arm.

### Non-codec caveats

These are NOT codec gaps but they are the axes on which the
`wit-js-bindgen` `--role runtime-guest` landing still needs work; a
plan-doc revision should treat them as their own scope items rather
than confuse them with the (nonexistent) codec gap:

1. **Handle lifecycle bridging.** TAG_OWN / TAG_BORROW carry a bare
   `u32 handle` (`codec.rs:48–49`). DuckLink returns owned resource
   handles from ~15 signatures (all four database resources, all five
   callback resources, all five registry resources, wasi:io/streams,
   wasi:io/poll, wasi:filesystem/types). The runtime-guest handles
   handle *transport*; JS-side lifecycle (drop / finalization / cross-
   realm), method-call dispatch (calling `connection.execute` vs
   `prepared-statement.execute`), and constructor plumbing are driver
   / emitter concerns. Non-trivial but scoped to
   `@tegmentum/wasmos-browser` + the wit-js-bindgen runtime-guest
   emitter.

2. **Encoding weight on the hot path.** Records, variants, enums, and
   flags all carry their labels on the wire
   (`codec.rs:41–47, 262–319, 424–478`). DuckLink's hot path is
   `callback-dispatch.call-scalar-batch-col` with a `list<colvec>`
   argument (`callback-dispatch.wit:22`): a `colvec` is `{ column,
   list<u8>, u32 }` (`column-types.wit:111–115`), and `column` is a
   27-arm variant (`column-types.wit:68–100`), each arm carrying its
   full label bytes per encoded value. The current jco path lifts
   through canonical-ABI memcpy; a runtime-guest bridge would pay the
   variant/record label surcharge on every column. This is a
   performance/design consideration for the plan doc, not a codec
   correctness gap — and it would motivate keeping the hot columnar
   path on jco or on a future canonical-ABI-shaped fast path even if
   the cold row-major paths land on runtime-guest.

3. **No structural type table on the wire.** The codec is
   deliberately verbose (see the `codec.rs:51–55` design note): the
   guest cannot consult the host's parsed component type table when
   servicing an export, so labels + indices are all on the wire. For
   deeply nested types (a `column::list-col(nested-column { encoded:
   list<u8> })` inside a `list<colvec>` inside
   `result<colvec, duckerror>`), the emitter side needs to walk the
   WIT type down to primitive leaves. Standard wit-js-bindgen work;
   not a codec gap.

## Recommendation

The wasm-cm runtime-guest byte-frame codec is a strict superset of
DuckLink's WIT type surface. **Every type constructor DuckLink's
`libduckdb` world (including WASI imports) uses has an implemented
codec tag.** The "seven-tag" observation from the prior W1
investigation was a property of what the `form-recovery` demo *chose to
implement in its hand-rolled JS mirror*, not of the runtime-guest
codec itself.

Path (b) — `wit-js-bindgen --role runtime-guest` emitter + elena-wasm
`@wasmos/dataset-ducklink` bridge package feeding the
`@tegmentum/wasmos-browser` driver — remains tractable without
cross-repo work on wasm-cm. Gap category (A) covers every DuckLink
type; (B) and (C) are empty. Size of the (b) path is therefore
governed by three non-codec workstreams that were already in scope:
the wit-js-bindgen runtime-guest emitter reaching feature parity
across the type-constructor surface listed in the previous section;
JS-side resource lifecycle bridging for the ~15 handle-returning
signatures; and a plan-doc call on whether the columnar
`call-scalar-batch-col` hot path stays on jco (or on a future
canonical-ABI-shaped fast path) or takes the label-surcharge hit on
runtime-guest. None of those require a wasm-cm-side codec change.

## Cross-links

- Codec source + tag table:
  - `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs:25–115`
    (docs + `TAG_*` constants)
  - `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs:159–172`
    (frame envelope)
  - `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs:180–342`
    (`encode_value`)
  - `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs:387–491`
    (`decode_value`)
- Backing enum:
  - `~/git/wasm-cm/crates/wasmcm-canonical/src/value.rs:38–156`
    (`ComponentValue`)
- C-ABI export sites that use the codec:
  - `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/exports.rs:875–998`
    (`wasmcm_call_export_v2`)
  - `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/exports.rs:1427–1457`
    (`wasmcm_register_host_provider`)
  - `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/exports.rs:1826-…`
    (`wasmcm_instantiate_with_imports_v2`)
- DuckLink WIT surface:
  - `~/git/ducklink/wit/core/duckdb-core.wit:1–182` (world + `database`
    interface exports)
  - `~/git/ducklink/wit/core/wit/deps/duckdb-extension/types.wit:1–235`
    (`logicaltype`, `duckvalue`, `duckerror`, `capabilitykind`,
    `funcflags`, `loglevel`, records)
  - `~/git/ducklink/wit/core/wit/deps/duckdb-extension/column-types.wit:1–117`
    (`column` variant, `colvec` — hot-path columnar surface)
  - `~/git/ducklink/wit/core/wit/deps/duckdb-extension/callback-dispatch.wit:1–41`
    (row-major + columnar dispatch)
  - `~/git/ducklink/wit/core/wit/deps/duckdb-extension/runtime.wit:1–87`
    (registry + callback resources)
  - `~/git/ducklink/wit/core/wit/deps/duckdb-extension/config.wit:1–17`
  - `~/git/ducklink/wit/core/wit/deps/duckdb-extension/logging.wit:1–10`
- WASI imports (type-constructor surface):
  - `~/git/ducklink/wit/core/wit/deps/wasi-cli/environment.wit:1–22`
  - `~/git/ducklink/wit/core/wit/deps/wasi-cli/stdio.wit:1–26`
  - `~/git/ducklink/wit/core/wit/deps/wasi-filesystem/preopens.wit:1–12`
  - `~/git/ducklink/wit/core/wit/deps/wasi-filesystem/types.wit:27–658`
    (`descriptor` + all supporting types)
  - `~/git/ducklink/wit/core/wit/deps/wasi-io/streams.wit:1–290`
    (`input-stream`, `output-stream`, `stream-error`)
  - `~/git/ducklink/wit/core/wit/deps/wasi-io/poll.wit:1–48`
  - `~/git/ducklink/wit/core/wit/deps/wasi-io/error.wit:1–35`
  - `~/git/ducklink/wit/core/wit/deps/tvm/tvm.wit:1–37`
- Reference demos (informational — the "seven-tag" prior finding):
  - `~/git/wit-js-bindgen/examples/wasmos-browser/form-recovery/main.mjs:76–232`
  - `~/git/wit-js-bindgen/examples/wasmos-browser/smoke-package/main.mjs:1–80`
  - `~/git/wit-js-bindgen/examples/wasmos-embedder/src/embedder-callbacks-impl.mjs:29–69`
  - `~/git/wit-js-bindgen/examples/wasmos-embedder/src/transport-impl.mjs:82–88`
    (core-Wasm `HOST_VT_*` — NOT the component-value codec)
- Prior investigation (context):
  - `/private/tmp/claude-501/-Users-zacharywhitley-git-elena-wasm/8883fc19-ea1f-4147-9cd5-d9c201fff074/tasks/a7f864d4de2cd6a29.output`
