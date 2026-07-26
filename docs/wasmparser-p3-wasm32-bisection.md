# wasmparser P3 wasm32 "parse trap" — bisection resolved

Status (2026-07-26): **Root cause identified — this was NOT a
wasmparser bug.** The trap was a host-driver bug in
`WasmcmRuntimeGuestLoader.parseComponent`, in which a null return
from `wasmcm_alloc` (the guest's 64 KiB dispatch-scratch stack ran
out on a 140 KiB fixture) was blindly used as a write target,
clobbering the guest's own `.rodata` section at address 0 and
corrupting the very static strings `wasmparser::Error` later
referenced. Fixed on the JVM side; the wasm-cm-parser bisection
compat shim ships as follow-up infrastructure.

## What the trap actually was

`wasmcm_alloc(size, align)` is the guest's dispatch-scratch bump
allocator, backed by a 64 KiB static region in
`crates/wasmcm-runtime-guest/src/allocator.rs`. Its contract on
exhaustion is "return null pointer", not "grow memory". The P3
fixtures we drive (`wasi_p3_http_cm.component.wasm` at 140 KB,
`adapter-wasm-cm.component.wasm` at 126 KB) both exceed that scratch
size, so `wasmcm_alloc(len, 1)` returned `0`.

`WasmcmRuntimeGuestLoader.parseComponent` did not check for the
null return. It called `memory.write(0, componentBytes)` — a 140 KB
write starting at guest linear-memory address 0. That linear-memory
region is where the guest's `.rodata` (and low-address `.data`)
segments live, so the write overwrote a large chunk of the guest's
static strings — including the `&'static str` literals wasmparser
carries for its `Error::_new` messages.

Downstream, when `wasmparser::Validator::payload` classified a
component-model type-declaration section (WIT interface
`tegmentum:common/errors@0.1.0`, enum `error-category`, case
`already-exists`) as, say, "unknown component-model type", it
constructed an `Error` whose message pointed at what was supposed to
be a static template string — but the static region now held raw
component bytes. The resulting `String { ptr, len, cap }` had garbage
in `cap`. When the `Error` dropped, `alloc::raw_vec::RawVec` handed
`dlmalloc::dealloc` a bogus `Layout` and the guest trapped.

The trap address `762930273` (`0x2D796461`, ASCII `"ady-"`) and
adjacent limit `1937702912` (`0x736C7365`, ASCII `"exis"`) are the
tell. Those bytes are offsets 4-7 and 8-11 of the interned
`"already-exists"` case label. The bytes come from the just-written
component blob, not from any `wasmparser` allocation.

x86_64 native never reproduced it because the OS gives the parser
static data at a virtual-memory offset far from `0`, and the driver
there uses `wasmparser::Validator::payload` directly on a `&[u8]`
rather than routing bytes through a guest-side scratch allocator.

## Fix

`WasmcmRuntimeGuestLoader.parseComponent` (JVM side, wasm-cm):

* Detect `wasmcm_alloc == 0` for the component-bytes buffer.
* Compute how many pages the fixture needs (`⌈len/64K⌉ + 1`) and
  call `memory.grow(N)`.
* Write the fixture into the fresh page top instead of address 0.
* Free path skips the `wasmcm_free` call for the grown region — the
  extra pages stay reserved for the life of the guest instance
  (component-loading is one-shot, cost is bounded by fixture size).

Downstream: `wasmparser` is untouched; the workspace pin stays at
`0.254`.

## Bisection compat feature (bonus deliverable)

`crates/wasmcm-parser` and `crates/wasmcm-validator` now expose a
`wp-le-252` cargo feature that lets the crates compile against
wasmparser 0.250-0.252. This preserves the ability to bisect the
parser translation layer against older wasmparser releases if a
future regression appears. The compat gates cover:

* `ComponentExternName.version_suffix` / `.external_id` — only
  present on wasmparser ≥ 0.253.
* `WasmFeatures::CM_CANON_NAMES` — only present on wasmparser
  ≥ 0.253.
* `CanonicalFunction::{ThreadResumeLater, ThreadSuspendThenResume,
  ThreadYieldThenResume, ThreadSuspendThenPromote,
  ThreadYieldThenPromote}` — only present on wasmparser ≥ 0.253.
  Under `wp-le-252` a wildcard arm absorbs the additional variants
  wasmparser 0.252 carries (`ResourceDropAsync`,
  `ThreadSuspendTo{Suspended}`, `ThreadUnsuspend`,
  `ThreadYieldToSuspended`) that were removed in 0.253.
* `BinaryReaderError::missing_wasm_feature()` accessor on the
  validator — only present on wasmparser ≥ 0.253.

To bisect against wasmparser 0.250-0.252:

```
# workspace Cargo.toml
wasmparser = { version = "=0.252.0", default-features = false,
    features = ["validate", "component-model", "hash-collections"] }

cargo build \
    -p wasmcm-runtime-guest \
    --target wasm32-unknown-unknown --release \
    --features "wasmcm-parser/wp-le-252 wasmcm-validator/wp-le-252"
```

Going below 0.250 requires additional gating (the tuple-struct name
shape `ComponentImportName(&str)` returns and the `FuncExact`
variants disappear at 0.243). That extension is deferred until we
have a live wasmparser regression to justify the extra churn.

## Repro (post-fix)

The reproducer test lives at
`hosts/rust/tests/bisection_p3_parse.rs`. It builds the runtime
guest, then either grows memory (default) or clobbers `.data` at
address 0 (`WASMCM_WRITE_MODE=clobber`). The clobber mode still
reproduces the old trap shape — useful as a regression-guard demo:

```
# succeeds (post-fix path):
cargo test -p wasmcm-host-rust --test bisection_p3_parse -- --nocapture

# reproduces the historical trap (educational):
WASMCM_WRITE_MODE=clobber cargo test -p wasmcm-host-rust \
    --test bisection_p3_parse -- --nocapture
```

## Endive tests

`adapters/endive/…/AdapterWasmCmProbeTest`:

* `httpCmParsesCleanly_regressionGuardForNullAllocClobber` — was
  `httpCmParses_reproducesWasm32ParserTrap` (`assumeTrue`-skipped
  on the trap). Now a pass-by-outcome regression guard: parses the
  same 140 KB P3 fixture and asserts a non-zero component handle.
* `adapterParseAndInstantiate` — parseComponent path is now
  green. `instantiateWithImports` continues to skip on
  `"unsupported feature at this milestone: async component-model
  features at M4"` — an unrelated milestone-scoped gap, not the
  trap.

The wasi-rs `WasmcmAdapterSmokeTest.connectorInstantiateSmoke`
`@Disabled` annotation can be revisited on the wasi-rs side; it also
falls back to the M4 async-CM gap on the instantiate path, so
un-skipping is only useful once M5's async support lands.

## Instrumentation trail (for reference)

Prior to the root-cause diagnosis these were the observations that
kept the bug pointed the wrong direction:

* Shortcutting `err.message().to_string()` in
  `wasmcm-parser/src/wp_err.rs` (only reading `.len()`, never
  touching the buffer) moved the trap to `drop_glue::<Error>` —
  confirmed the corruption was in the `Error` value itself, but did
  not distinguish "internal wasmparser miscompile" from "&'static
  str pointer to now-corrupt memory".
* `lto = "off"` / `opt-level` / debug-symbol / strip / `hash-
  collections` feature toggles — all produced the same trap. The
  invariance across codegen knobs was the biggest hint that the
  problem was not codegen-shape-dependent, i.e. was data-driven.
* The invariance of trap-address bytes across two different fixture
  blobs would have flagged this earlier had we noticed both fixtures
  import `tegmentum:common/errors@0.1.0` and were written to the
  same low address — same source bytes at same offset ⇒ same trap
  address.

## Files touched

* `docs/wasmparser-p3-wasm32-bisection.md` — this document (rewritten).
* `adapters/endive/src/main/java/run/tegmentum/wasmcm/endive/WasmcmRuntimeGuestLoader.java`
  — `parseComponent` null-alloc / memory-grow fix.
* `adapters/endive/src/test/java/run/tegmentum/wasmcm/endive/AdapterWasmCmProbeTest.java`
  — un-skip the parse probe, keep instantiate as a milestone-gated
  skip.
* `crates/wasmcm-parser/{Cargo.toml, src/{canon.rs, features.rs, imports_exports.rs}}`
  — bisection-compat `wp-le-252` feature + cfg gates.
* `crates/wasmcm-validator/{Cargo.toml, src/glue.rs}`
  — mirror `wp-le-252` feature.
* `hosts/rust/tests/bisection_p3_parse.rs` — repro harness with
  `WASMCM_WRITE_MODE=clobber|grow` toggle.
