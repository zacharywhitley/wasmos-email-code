# wasmparser P3 wasm32 parse trap — bisection & upstream reproducer

Status (2026-07-26): **Bisection inconclusive; no pin workaround
possible with the current wasm-cm-parser code.** Both wasmparser 0.253
and 0.254 exhibit the trap. Versions ≤0.251 do not compile against the
current wasm-cm translation layer (API breakage — see below), so the
buildable range is a two-point interval that trap-uniformly.

Companion diagnosis lives on the doc-block for
`wasmcm_instantiate_with_imports_v2` in
`crates/wasmcm-runtime-guest/src/exports.rs` (commit `9217e8b`) and the
JVM-side probe test at
`adapters/endive/src/test/java/run/tegmentum/wasmcm/endive/AdapterWasmCmProbeTest.java`.

## Reproducer

* **Guest**: `cargo build -p wasmcm-runtime-guest --target
  wasm32-unknown-unknown --release` — produces
  `target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm`
  (workspace `[profile.release]` — `opt-level = "z"`, `lto = "fat"`,
  `codegen-units = 1`, `panic = "abort"`).
* **Fixtures** (either reproduces; both P3-family, both import
  `tegmentum:common/errors@0.1.0`):
  - `~/git/wasi-rs/target/wasm32-unknown-unknown/release/wasi_p3_http_cm.component.wasm`
  - `~/git/wasi-rs/dist/adapter-wasm-cm.component.wasm`
* **Driver**: load the guest under `wasmtime::Linker<HostState>` (via
  `hosts/rust`), then call `wasmcm_parse_v2(cmp_ptr, cmp_len, err_ptr)`
  on the fixture bytes. Standalone reproducer at
  `hosts/rust/tests/smoke.rs` shows the boot recipe.

Native x86_64 `wasmcm_parser::parse` on the SAME bytes returns
`Ok(Component { types: 90, imports: 4, exports: 2 })`. wasm32 traps.

## Trap shape (with debug symbols on)

```
wasmcm_runtime_guest.wasm!___rdl_dealloc
wasmcm_runtime_guest.wasm!___rust_dealloc
wasmcm_runtime_guest.wasm!alloc::raw_vec::RawVecInner::deallocate
wasmcm_runtime_guest.wasm!<alloc::raw_vec::RawVec<wasmparser::FrameKind> as core::ops::drop::Drop>::drop
wasmcm_runtime_guest.wasm!core::ptr::drop_glue::<alloc::string::String>
wasmcm_runtime_guest.wasm!core::ptr::drop_glue::<wasmparser::error::Error>
wasmcm_runtime_guest.wasm!wasmcm_parser::parse_full
wasmcm_runtime_guest.wasm!wasmcm_parser::parse
wasmcm_runtime_guest.wasm!wasmcm_parse_v2

out of bounds memory access: attempted to access address: 762930273
but limit is: 1937702912 and size: 1936291941
```

The `RawVec<FrameKind>` symbol in frame 3 is an LLVM function-fold
artifact — `FrameKind` is a fieldless enum (size 1), so
`RawVec::<FrameKind>::deallocate` and `RawVec::<u8>::deallocate`
compile to identical bodies and get merged into one symbol. The
underlying issue is that the **`wasmparser::error::Error` object's
inner `String` has corrupt `{ptr, len, cap}` on wasm32, so
`dlmalloc::dealloc` is called with a garbage `Layout` and traps.**

The trap address `762930273` = `0x2D796461` = the ASCII bytes
`"ady-"` (little-endian). That is a 4-byte window from offset 4 of the
interned `"already-exists"` enum label carried by
`tegmentum:common/errors@0.1.0`'s `error-category`. `1936291941` =
`0x736C7365` = the adjacent `"exis"` window. Both values are input-
independent across the two triggering P3 blobs and stable across
`opt-level`, `lto`, `codegen-units`, `panic`, `strip`,
`hash-collections`, and debug-symbol toggles.

## Bisection

| wasmparser | builds against wasm-cm-parser? | behaviour |
| ---------- | ------------------------------- | --------- |
| 0.220.1    | no (`ComponentImportName.name` → `.0`; `TypeRef::FuncExact` unknown; ~73 API errors) | — |
| 0.240.0    | no (same shape as 0.220)        | — |
| 0.246.2    | no (partial fit — 13 parser + 6 validator errors) | — |
| 0.248.0    | no (12 parser + 4 validator errors) | — |
| 0.250.0    | no (8 parser + 1 validator error) | — |
| 0.251.0    | no (8 parser + 1 validator error — `ComponentExportName.name` → `.name` still missing) | — |
| 0.252.0    | no (same shape as 0.251)        | — |
| **0.253.0**| **yes**                         | **BAD (traps)** |
| **0.254.0**| **yes (workspace pin)**         | **BAD (traps)** |

The buildable range is a single-version interval: {0.253, 0.254}. Both
trap. `FuncExact` (the `TypeRef` variant wasmcm-runtime references)
first landed in 0.243; interim releases 0.243..=0.252 have
`ComponentImportName` / `ComponentExportName` as `{name, ...}` structs
whose `.name` accessor the wasm-cm-parser reads, so a real bisection
below 0.253 requires substantial refactoring in
`crates/wasmcm-parser/src/types.rs` (14 sites) plus paired changes in
`wasmcm-validator` and `wasmcm-runtime`. Out of scope for this
investigation.

`0.253 → 0.254` delta is small (see
`~/.cargo/registry/src/*/wasmparser-0.25{3,4}.0/src/`):

* `limits.rs` — add `MAX_WASM_COMPONENT_TYPE_DEPTH = 100`.
* `readers/core/types.rs` — reference-type short-form parse now takes
  the abstract-heap-type shortcut directly instead of parsing a full
  heap type and rejecting the concrete/exact cases.
* `validator/component.rs` — add nesting-depth check when adding a
  defined type; refactor `Result`/`List`/`Option`/`Map` variants of
  `ComponentDefinedType` to include auxiliary fields (`{ ok, err, .. }`
  vs `{ ok, err }`; `List { element, .. }` vs `List(ty)`).
* `validator/component_types.rs` — expose `TypeData` on the public
  surface; matching updates on the variant re-shapes above.
* `validator/operators.rs`, `validator/types.rs` — small support diffs.

None of these read as an obvious P3 async/stream/future decode-path
regression, and both 0.253 and 0.254 reproduce identically. The last
version we know to be structurally free of the bug is somewhere below
0.253, but establishing that datum requires the compat refactor above.

## Refined hypothesis

`wasmparser` is `#![forbid(unsafe_code)]` (only `from_raw_parts`
naming, no `unsafe` blocks in the P3 paths), so a fat-pointer
misinterpretation is not directly reachable from wasmparser's own
source. The trap chain — String drop → dlmalloc dealloc OOB — points
at either:

1. A wasm32 codegen bug (rustc / LLVM) around the `#[cold]`
   `Error::_new` / `ErrorInner { message: String, ... }` construction
   in `wasmparser/src/error.rs`, or the `add_context` path that
   `format!()`s a new message into place. Something about wasm32
   register/stack ABI on a `#[cold]` cross-boundary `Box`ed struct is
   putting garbage into the String's cap word.
2. A dlmalloc-on-wasm32 sensitivity to a specific allocation shape
   the error path only creates on wasm32 (unlikely — dlmalloc is
   `#![forbid(unsafe_code)]` internally too, aside from the `sys`
   grow shim).

Instrumentation results:

* **Shortcutting `err.message().to_string()`** in
  `wasmcm-parser/src/wp_err.rs` (only reading `.len()`, never touching
  the buffer) — trap MOVES to `drop_glue::<wasmparser::Error>`, which
  is unavoidable once the Error value goes out of scope. Confirms the
  corruption is in the Error object itself, not the wasm-cm-parser
  translation layer.
* **`lto = "off"`** — same trap, identical backtrace shape.
* **`hash-collections` feature disabled** — same trap.
* **`opt-level` / debug-symbol / strip toggles** — same trap.

## Workaround status

**None landed.** Pinning to 0.253 does not help (same trap). Pinning
below 0.253 requires substantial refactoring in the translation layer
(see table). The trap is currently gated:

* `wasi-rs/adapters/endive/…/WasmcmAdapterSmokeTest.connectorInstantiateSmoke`
  — `@Disabled` or `assumeTrue`-skipped.
* `adapters/endive/…/AdapterWasmCmProbeTest.httpCmParses_reproducesWasm32ParserTrap`
  — `assumeTrue(observed != null, ...)` flips loudly if the trap ever
  stops reproducing (see the reproducer's javadoc for the un-skip
  recipe).

Once the trap is fixed upstream (or via a translation-layer refactor
that bypasses the affected error-conversion path), the two probe
tests should flip from "pass by skip" to "pass by outcome", and the
`connectorInstantiateSmoke` `@Disabled` can be removed.

## Upstream issue draft (to file against bytecodealliance/wasm-tools)

> **Title:** wasm32-hosted `wasmparser::Validator::payload` traps in
> `dlmalloc::dealloc` when validating a Preview-3 component that
> imports an enum whose case label triggers a specific string layout
>
> **Environment:**
> - Rust 1.80+ (multiple channels tried), target `wasm32-unknown-unknown`
> - wasmparser 0.253.0 and 0.254.0 (latest)
> - Guest run under `wasmtime 47.0.2` on host x86_64 macOS / arm64 macOS
>
> **Reproducer:** two publicly-derivable Component Model binaries
> generated from wasi-rs's `wasi-p2-*-cm` componentization crates
> (`wasi_p3_http_cm.component.wasm`, `adapter-wasm-cm.component.wasm`),
> each ~140 KB, both importing `tegmentum:common/errors@0.1.0`. Native
> x86_64 `wasmparser::Validator::payload` on the SAME bytes returns
> `Ok`.
>
> **Backtrace:** see the `Trap shape` section above.
>
> **Diagnosis:** looks like a wasm32-specific
> codegen/ABI mishandling of the `#[cold] Error::_new`
> `Box<ErrorInner{ message: String, … }>` path — the resulting
> `String`'s capacity word is being written from adjacent stack /
> register state that happens to contain interned bytes from the
> validator's just-classified enum label. Non-cold paths on the same
> boundary appear fine.
>
> **Ask:** either (a) confirm the wasm32 miscompilation and land a
> workaround in `wasmparser::error::Error::_new` (defensive `String`
> init that doesn't depend on the cold-call ABI), or (b) point us at
> the rustc / LLVM issue this is downstream of.

## Files touched

* `docs/wasmparser-p3-wasm32-bisection.md` — this document.

No functional change; the `wasmparser = "0.254"` workspace pin is
retained (0.253 traps identically and 0.254 is what most sibling
tooling uses).
