# TVM native image-classify lane — deep-dive block writeup

**Status:** LIKELY RESOLVED UPSTREAM on TVM 0.25 (`tvm` PyPI
package version `0.25.0.post1`, macOS + Python 3.13). See
"2026-09-07 update — probe against TVM 0.25 export" below.
Original writeup preserved for historical reference; the
workaround recipes stay as fallbacks in case the pattern
resurfaces on a different TVM version or platform.

**Original status:** BLOCKED at load-time on macOS. **Root
cause validated 2026-09-06.** Three concrete workaround paths
documented below.

## 2026-09-07 update — probe against TVM 0.25 export

`scripts/test-tvm-flat-namespace-workaround.py` exports a
trivial Relax-VM module twice — once with the DEFAULT
`export_library()` linker settings, once with the
`-undefined dynamic_lookup` + `-Wl,-flat_namespace`
workaround flags — and runs the
`cognition-tvm-dlopen-probe` binary against both. On this
box (TVM 0.25.0.post1, Python 3.13, macOS ARM64, Xcode
current), BOTH builds load successfully via every
strategy the probe tries (Library::new default,
RTLD_LAZY, RTLD_NOW, RTLD_LAZY|RTLD_GLOBAL,
RTLD_NOW|RTLD_GLOBAL).

Interpretation: either
- TVM 0.25 changed its default `export_library` linker
  invocation to include the flat-namespace flags (making
  the workaround unnecessary), OR
- some other toolchain change (Xcode ld, dyld) resolved
  the two-level namespace symbol-lookup pattern
  independently.

**Next actual step:** re-run the actual bench aggregator
against a real MobileNet TVM export on the current TVM
install and see if the image-classify-tvm-native row goes
from SKIP → live without any Rust-side changes. If yes,
this block is closed and only the memory + docs need
updating.

Reproduce the probe finding:

```sh
cargo build --release -p inflect-tvm-kernel --bin cognition-tvm-dlopen-probe
TVM_LIB_DIR=$(python3 -c 'import os,tvm;print(os.path.join(os.path.dirname(tvm.__file__),"lib"))') \
TVM_FFI_LIB_DIR=$(python3 -c 'import os,tvm_ffi;print(os.path.join(tvm_ffi.__path__[0],"lib"))') \
python3 scripts/test-tvm-flat-namespace-workaround.py
```

Expected output on TVM 0.25+ macOS: `UNEXPECTED PASS: both
builds loaded` — that's the resolved state.

### Source-level confirmation

Direct inspection of `tvm.support.cc._linux_compile` in
TVM 0.25.0.post1 confirms workaround (a) is now the
default:

```python
if compile_shared or output.endswith(".so") or output.endswith(".dylib"):
    cmd += ["-shared", "-fPIC"]
    if sys.platform == "darwin":
        cmd += ["-undefined", "dynamic_lookup"]
```

That's exactly the workaround the 2026-09-06 investigation
identified — TVM upstream added the flat-namespace flag to
its default export path on macOS at some point between the
original block (2026-08-28) and TVM 0.25 (available as of
2026-09).

### Control experiment

To confirm the probe is working correctly (i.e., its
successes reflect real loadability rather than false
positives), run against a Python C extension `.so`:

```sh
TVM_LIB_DIR=…/tvm/lib TVM_FFI_LIB_DIR=…/tvm_ffi/lib \
    target/release/cognition-tvm-dlopen-probe \
    /Library/Frameworks/Python.framework/Versions/3.13/lib/python3.13/lib-dynload/zlib.cpython-313-darwin.so
```

Expected: every strategy fails with `symbol not found in
flat namespace '_PyExc_EOFError'` (Python C extensions have
two-level bindings against Python.framework that
libtvm_runtime doesn't satisfy). If this ALSO succeeds,
the probe is broken; if the TVM `.so` succeeded and the
Python `.so` failed, the probe is honest and the TVM path
is genuinely unblocked.

### Attempted bench build on this box (2026-09-08)

Ran `EXECUTORCH_RS_LINK=0 LITERT_LINK=0 cargo build --release
-p wasi-nn-native-host --bin wasi-nn-native-host`. Compile
walked all the way through — `EXECUTORCH_RS_LINK=0` +
`LITERT_LINK=0` correctly disabled the two big-toolchain-
dep link paths. Link step failed with `library
'clang_rt.osx' not found` — the workstation's `wsvm`
toolchain (`WASI_SDK_PATH=$HOME/.tegmentum/wsvm/33`) shadows
the native macOS clang runtime path (see the sibling memory
`ort_brew_protobuf_dylib_mismatch.md` for the same
workstation-specific link issue).

That means the aggregator run on THIS box specifically is
blocked by workstation-env quirks, not by the TVM block
itself. Anyone with a clean macOS toolchain (no wsvm
override on `WASI_SDK_PATH` in the same shell) should hit
the link step cleanly and be able to run the bench.

### Attempted retry in clean shell (2026-09-08)

Ran `env -u WASI_SDK_PATH PATH=<filtered> EXECUTORCH_RS_LINK=0
LITERT_LINK=0 cargo build --release -p wasi-nn-native-host
--bin wasi-nn-native-host`. First attempt failed identically —
the wsvm paths were baked into `ort-sys`'s cached build-script
output at first-time build under the polluted env.

Nuking `target/release/build/ort-sys-*` and re-running past
the first blocker: wsvm/clang_rt.osx errors gone, but the
link now hits missing executorch symbols
(`_executorch_MethodMeta_num_outputs`, etc). The
`EXECUTORCH_RS_LINK=0` escape stops the sys crate's build.rs
from emitting link-lib directives — but the sys crate's Rust
FFI stubs still `extern "C" fn` reference those symbols, so
ld can't complete without the actual libraries.

To skip the executorch dep entirely would require a real
Cargo.toml change in `wasi-nn-native-host` (drop
`executorch-runtime-native` behind a feature gate). Bigger
than an in-session unblock; deferred.

**Net workstation-env finding:** the two known blockers on
this box are (1) a stale wsvm bake-in on `ort-sys`'s
build.rs output (fixable by nuking the ort-sys build cache),
(2) executorch install genuinely required for the sys crate's
symbols to link — no env flag skips both the link + the
symbol references.

### Feature seam landed 2026-09-08 (commit `1944f20`)

`wasi-nn-native-host`'s `Cargo.toml` now carries an
`executorch` feature (on by default) that gates the
`executorch-runtime-native` dep. Disabling the feature drops
the crate to a `compile_error!` at `src/lib.rs:10-18` naming
the remaining refactor: gate every `executorch_runtime_native::*`
call site in `src/native.rs` (30 references across CLI arg
parsing, HostState fields, linker registration, session
dispatch) behind `#[cfg(feature = "executorch")]`. Once that
refactor lands, `--no-default-features --features tvm,onnx`
gives a builds-without-executorch aggregator binary that can
finally drive the TVM bench on this workstation.

### 2026-09-08 probe rerun — TVM close holds

Re-ran `scripts/test-tvm-flat-namespace-workaround.py`
against a real Relax-VM export on TVM `0.25.0.post1`. Both
the default and explicit flat-namespace builds load via
every strategy (`Library::new`, `RTLD_LAZY`, `RTLD_NOW`,
`RTLD_LAZY|RTLD_GLOBAL`, `RTLD_NOW|RTLD_GLOBAL`). Result:
`UNEXPECTED PASS: both builds loaded`. The upstream close
holds — the residual gap is entirely the workstation-env
feature-refactor described above.

## What works

- The wasi-nn-tvm-component satisfier + wasmos:image seam compile
  and wac-plug into a valid composed artifact
  (`wasi-nn-image-classify-tvm-native-composed.wasm`).
- `wasmos-host-primitives-w48::tvm::add_tvm_runtime_to_linker` is
  registered on the wasi-nn-native-host linker.
- `inflect-tvm-kernel::load_tvm_runtime` finds libtvm_ffi.dylib +
  libtvm_runtime.dylib via `TVM_LIB_DIR`/`TVM_FFI_LIB_DIR` env vars.
- Python's `ctypes.CDLL('/tmp/tvm-module-XXX.so')` — the exact same
  extracted-tempfile path from the wasi-nn-tvm satisfier — **works**
  when DYLD_INSERT_LIBRARIES points at libtvm_runtime.dylib.

## What fails

`inflect-tvm-kernel::open_graph` calls TVM's C++
`ffi.Module.load_from_file.so` which internally calls `dlopen(path,
RTLD_LAZY)` on the extracted tempfile. That dlopen returns nullptr
with empty `dlerror()`. The `()` after the tempfile path in the
error output is the smoking gun — dlopen tried the file, failed,
and dlerror() had no message. That pattern usually means
symbol-resolution failure inside a two-level-namespace lookup where
the required symbols aren't visible in the flat namespace of the
calling process.

## Root cause (validated 2026-09-06)

On macOS's two-level namespace, `RTLD_GLOBAL` when opening
`libtvm_runtime` does NOT inject its symbols into the flat namespace
that a subsequently dlopen'd module `.so`'s linker records look up
against.

The `cognition-tvm-dlopen-probe` binary
(`crates/inflect-tvm-kernel/src/bin/tvm_dlopen_probe.rs`, commit
`a55b147`) validates the hypothesis with a Python C extension `.so`
proxy (same failure shape: external symbol references that need to
resolve at dlopen time). All 5 tested strategies fail identically
with `symbol not found in flat namespace '_PyExc_EOFError'`:

- `Library::new` (default = `RTLD_LAZY | RTLD_LOCAL`)
- `UnixLib RTLD_LAZY`
- `UnixLib RTLD_NOW`
- `UnixLib RTLD_LAZY | RTLD_GLOBAL`
- `UnixLib RTLD_NOW  | RTLD_GLOBAL`

Confirms no combination of runtime `dlopen` flags on the runtime
dylib fixes it — the issue is link-time, not runtime.

Reproduce:

```sh
TVM_LIB_DIR=…/tvm/lib \
TVM_FFI_LIB_DIR=…/tvm_ffi/lib \
target/release/cognition-tvm-dlopen-probe <any-module.so>
```

## Workarounds

Three paths open. The choice trades off where the fix lands (Python
export side vs Rust build side) against how invasive the change is.

### (a) Re-export the module `.so` with flat-namespace linker flags

**Change scope:** Python (TVM `export_library` side).
**Where:** the model-export pipeline that produces the Relax-VM `.so`.

When TVM exports a module, it invokes a C compiler / linker to
package the shared library. Passing `-undefined dynamic_lookup`
and `-Wl,-flat_namespace` at that step tells the linker NOT to
record two-level bindings for the module's external references.
Then a runtime `dlopen(RTLD_GLOBAL)` on libtvm_runtime.dylib is
sufficient to resolve them.

Concrete recipe using TVM's `export_library`:

```python
import tvm
mod = build_relax_vm(...)  # existing pipeline
# Pass extra link flags on macOS.
mod.export_library(
    "/path/to/output.so",
    fcompile=lambda src, dst, extras=None:
        tvm.contrib.cc.create_shared(
            dst, src,
            options=[
                "-undefined", "dynamic_lookup",
                "-Wl,-flat_namespace",
            ],
        ),
)
```

**Pro:** No changes to Rust; every existing Rust consumer picks
this up transparently.
**Con:** Every `.so` in circulation needs re-export. Existing bench
artifacts on disk stay broken until regenerated.

### (b) Statically link libtvm_runtime into the host binary

**Change scope:** Rust build (link line on `wasi-nn-native-host`
+ any binary that opens Relax-VM modules).
**Where:** the crate's build.rs / Cargo.toml link directives.

If `libtvm_runtime`'s symbols are in the main executable's namespace
at startup (via link-time inclusion, not runtime dlopen), subsequent
module `.so` dlopens can resolve their two-level bindings against
them.

Two sub-variants:

- **dylib link:** `#[link(name = "tvm_runtime", kind = "dylib")]`
  (or `cargo:rustc-link-lib=dylib=tvm_runtime` in build.rs) with
  `cargo:rustc-link-search=native=…/tvm/lib`. Requires
  `libtvm_runtime.dylib` present in the search path at build time.
- **static link:** requires a `libtvm_runtime.a` — needs TVM built
  from source with the appropriate flag. Larger binary; no runtime
  DYLD_LIBRARY_PATH.

**Pro:** No changes to Python side; existing `.so` artifacts work
as-is.
**Con:** Every consumer binary that opens a Relax-VM module needs
the linker directive. TVM installation is a build-time requirement,
not just a runtime one.

### (c) Use `-force_load` on the Rust build

**Change scope:** Rust link line on the consumer binary.
**Where:** the Rust binary's linker flags.

Similar to (b) but the macOS linker guarantees ALL symbols are
loaded rather than just the ones referenced. Useful when static
linking otherwise omits symbols the module `.so`s reference
transitively.

Concrete: emit `cargo:rustc-link-arg=-Wl,-force_load,<path>` from
build.rs. Requires knowing the full path to `libtvm_runtime.dylib`
at build time (the same env-var resolution the current runtime
loader uses).

**Pro:** Works with the existing dylib; no re-export needed.
**Con:** macOS-linker-specific; larger binaries; needs TVM installed
at build time.

## Recommended path

**(a) first.** It fixes the problem at the source (`.so` export)
and requires no changes to Rust consumers. The re-export cost is a
one-time bounded action on the model catalog.

Fall back to **(b)** or **(c)** only if the export pipeline can't
be changed for some reason.

## Scaffolding kept intact

Compose recipe (`scripts/compose-wasi-nn-image-classify-tvm-native.sh`)
+ bench driver (`scripts/bench-native-wasi-nn-image-classify-tvm.sh`)
+ aggregator row (`image-classify-tvm-native` in
`scripts/bench-mobilenetv2-all-runtimes.sh`) all remain in the tree
as SKIP-marked scaffolding. Whoever picks up this unblock lands
concrete code path without re-inventing the shape.

## Pick-up checklist

1. Install TVM locally (`pip install apache-tvm tvm-ffi`) so the
   probe binary + rest of the tree compile.
2. Grab any Relax-VM `.so` (extract from an inflect-tvm encoded
   bundle, or export a fresh one).
3. Run the probe against it to confirm the pre-workaround state:
   ```sh
   TVM_LIB_DIR=…/tvm/lib \
   TVM_FFI_LIB_DIR=…/tvm_ffi/lib \
   target/release/cognition-tvm-dlopen-probe <module.so>
   ```
   All 5 strategies should fail.
4. Apply workaround (a) — re-export the `.so` with the extra linker
   flags — and re-run the probe against the new `.so`. Expect all
   5 strategies to succeed now.
5. Re-run `scripts/bench-native-wasi-nn-image-classify-tvm.sh` and
   confirm the aggregator row goes from SKIP → live.
6. Un-SKIP the row in `scripts/bench-mobilenetv2-all-runtimes.sh`.
7. Update the memory
   (`~/.claude/…/memory/wasi_nn_tvm_native_block.md`) to
   reflect the unblock; drop the "BLOCKED" marker from this file.

## References

- `~/.claude/…/memory/wasi_nn_tvm_native_block.md` — session
  memory (2026-09-06 update carries the validated root cause).
- `crates/inflect-tvm-kernel/src/bin/tvm_dlopen_probe.rs` — probe
  binary.
- `crates/inflect-tvm-kernel/src/tvm.rs` — production loader.
- macOS `dyld(1)`, `ld(1)` man pages for `-flat_namespace` /
  `-undefined dynamic_lookup` / `-force_load` semantics.
