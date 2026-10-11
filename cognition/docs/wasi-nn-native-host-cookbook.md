# wasi-nn-native-host cookbook — adding a new lane

**Companion to** `docs/wasi-nn-native-lanes.md` (architecture).
**Audience:** engineers wiring a fifth or sixth wasi:nn primitive
into the shared native host binary.

The trilateral+ pattern is deliberate: one wasmtime binary
(`crates/wasi-nn-native-host/`) satisfies wasi:*, wasmos:image, and
every `host:<runtime>-runtime` primitive on a single Linker. Adding
a new lane means adding one primitive registration + one compose
recipe + one bench driver. This doc walks through the shape.

## The four moving parts

For a new runtime XYZ:

1. **Rust primitive crate** implementing `host:XYZ-runtime@0.1.0`.
   Two shapes in the tree today:
   - Dedicated crate: `crates/executorch-runtime-native/`,
     `crates/litert-runtime-native/`. Owns its own dylib link
     discipline (build.rs whole-archiving backend libs). Exports
     `add_XYZ_runtime_to_linker::<T>(&mut linker, getter)`.
   - Combined crate: `crates/wasmos-host-primitives-w48/` bundles
     ORT + TVM primitives together (mirrors the w47/w34 pattern
     from wasmos). Same `add_*_to_linker` shape per primitive.

2. **wasi:nn satisfier component**
   (`crates/wasi-nn-XYZ-component/`). Wasm component that exports
   `wasi:nn/*` and imports `host:XYZ-runtime/runtime@0.1.0` + any
   ancillary interfaces. Compiled to a `.wasm` via `cargo component
   build --release -p wasi-nn-XYZ-component`.

3. **Compose recipe**
   (`scripts/compose-wasi-nn-image-classify-XYZ-native.sh`). Two-step
   wac plug: `smoke + satisfier → composed`. See
   `compose-wasi-nn-image-classify-ort-native.sh` for the template.
   The composed artifact imports `wasi:*` + `wasmos:image/*` +
   `host:XYZ-runtime/*`; the wasi-nn-native-host binary satisfies
   all three.

4. **Bench driver**
   (`scripts/bench-native-wasi-nn-image-classify-XYZ.sh`). Auto-detects
   `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` (shared host dep), generates
   a hermetic synthetic PNG (or honors `IMAGENET_SAMPLE_IMAGE`),
   invokes `wasi-nn-native-host --component ... --image ... --model
   ... --runs N`, aggregates RUN: lines into a BENCH: line.
   See `bench-native-wasi-nn-image-classify-ort.sh` for the template.

## Wiring on the native host

Two edits in `crates/wasi-nn-native-host/`:

1. **`Cargo.toml`**: add the dep.
   ```
   my-XYZ-runtime-native = { path = "../my-XYZ-runtime-native" }
   ```

2. **`src/native.rs`**: register on the linker next to the existing
   registrations.
   ```rust
   my_XYZ_runtime_native::add_XYZ_runtime_to_linker::<HostState>(
       &mut linker,
       |s: &mut HostState| &mut s.table,
   )
   .map_err(anyhow::Error::from)
   .context("my_XYZ_runtime_native::add_XYZ_runtime_to_linker")?;
   ```
   The ResourceTable is type-generic; XYZ sessions coexist with the
   other primitives' sessions in one table.

That's it — no HostState field needed unless the primitive requires
per-instance state beyond the ResourceTable.

## Wiring on the aggregator

`scripts/bench-mobilenetv2-all-runtimes.sh` needs:

- **`LEG_NAMES`**: append `image-classify-XYZ-native`.
- **`LEG_GOLD_ARGMAX`** + **`LEG_GOLD_ARGMAX_VALUE`**: append the
  first-run values from your new bench (goldens are per-lane).
- **Line var + `run_leg` + `emit_*_row` triple**: three new lines
  matching the pattern for the existing native rows.

Row lands `ok` when the emitted BENCH: line's argmax + argmax_value
match the goldens. First-run values become goldens; subsequent runs
should be bit-identical (each runtime's numeric substrate is
deterministic per-input).

## Input-name dispatch discipline

Different runtimes name their MobileNetV2 input differently. The
image-classify smoke's `classify()` dispatches by
`GraphEncoding`:

| Encoding    | Input name  | Runtime that uses it |
|:-----------:|:-----------:|:--------------------:|
| Pytorch     | `input_0`   | ExecuTorch (.pte)    |
| Onnx        | `data`      | ORT (mobilenetv2.onnx) |
| Autodetect  | `input_0`   | TVM (raw-tar)        |
| _ (default) | `input`     | LiteRT (TFLite)      |

Adding a new lane whose model uses a different input name means
adding an arm to `crates/wasi-nn-image-classify-smoke/src/lib.rs::classify`.

## Env-var contract

Every native bench script requires:

- `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` — even for non-executorch lanes,
  because `wasi-nn-native-host` transitively depends on
  `executorch-runtime-native` (executorch-sys has a hard link
  requirement). Auto-discovered via
  `$HOME/git/executorch/pip-out/temp.*/cmake-out`.
- Lane-specific `<RUNTIME>_LIB_DIR` at build time (LiteRT: TFLite
  static; ORT: bundled via ort crate download-binaries; TVM: bundled
  via TVM_LIB_DIR + TVM_FFI_LIB_DIR at runtime).
- Lane-specific `DYLD_LIBRARY_PATH` at run time when the primitive
  loads a native dylib the host binary doesn't statically link (e.g.
  `libtensorflowlite_c.dylib`).

See `docs/wasi-nn-native-lanes.md` for the full env-var table and
`docs/adopt-runtime-guest-perf-triage.md` +
`docs/adopt-vs-native-decomposition.md` for the perf story that
motivated the trilateral+.

## Why one binary?

The alternative shape (per-runtime host binaries) was considered and
rejected:

- Wasmtime's `Linker<HostState>` type is not composable across
  binaries; every host binary is its own registration surface anyway.
- The shared `wasmos:image` satisfier is the reason to co-locate —
  every image-classify lane needs the same seam; N binaries would
  each re-declare + re-link the `wasmos-image-host` crate.
- Per-runtime dylib link cost is paid only when that primitive is
  actually invoked (libloading is lazy for ORT/TVM); static-linked
  primitives (executorch, litert) pay their cost once at binary
  build regardless.
- Test-matrix ergonomics: one binary, N compose recipes, N bench
  scripts, one aggregator that runs everything.

The tradeoff is binary size — `wasi-nn-native-host` ships ~37 MB
release-mode (executorch-sys + LiteRT + ort-sys + TVM-loading
scaffolding). That's fine for a bench/dev binary; if a production
embedding wanted smaller, split into per-runtime binaries then.
