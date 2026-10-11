#!/usr/bin/env python3
"""Round-trip proof for the TVM flat-namespace workaround.

Exports a trivial TVM Relax-VM module TWICE — once with the
default linker flags, once with `-undefined dynamic_lookup`
`-Wl,-flat_namespace` — then runs the
`cognition-tvm-dlopen-probe` binary against each and asserts
the flag-carrying build succeeds where the flag-less build
fails on macOS.

See docs/wasi-nn-tvm-native-block.md for the root-cause writeup.

## Skip conditions

- TVM Python bindings not importable → skip.
- Probe binary not built at `target/release/cognition-tvm-dlopen-probe`
  → skip.
- Non-macOS platform → skip (Linux uses flat namespace by default;
  both builds pass; the workaround is a no-op).

## Usage

    cargo build --release -p inflect-tvm-kernel --bin cognition-tvm-dlopen-probe
    TVM_LIB_DIR=…/tvm/lib TVM_FFI_LIB_DIR=…/tvm_ffi/lib \\
        python3 scripts/test-tvm-flat-namespace-workaround.py

## Exit codes

    0  Test ran (either passed the round-trip or SKIPped for a
       documented reason).
    1  Test ran on macOS with TVM + probe available AND the
       flag-carrying build did NOT succeed — the workaround is
       broken.
    2  Argv / IO error.
"""

import os
import platform
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def skip(reason: str) -> None:
    print(f"SKIP: {reason}", file=sys.stderr)
    sys.exit(0)


def repo_root() -> Path:
    return Path(__file__).resolve().parent.parent


def probe_binary() -> Path:
    return repo_root() / "target/release/cognition-tvm-dlopen-probe"


def run_probe(module_path: Path) -> int:
    """Return the probe binary's exit code — 0 if any strategy
    succeeded, 1 if every strategy failed.
    """
    env = os.environ.copy()
    # Env vars carry through so the probe finds the runtime dylibs.
    result = subprocess.run(
        [str(probe_binary()), str(module_path)],
        env=env,
        capture_output=True,
    )
    print(
        f"probe {module_path.name}: exit {result.returncode}",
        file=sys.stderr,
    )
    if result.stdout:
        for line in result.stdout.decode(errors="replace").splitlines():
            print(f"  {line}", file=sys.stderr)
    return result.returncode


def export_module(
    output_path: Path,
    with_flat_namespace: bool,
) -> None:
    """Build a trivial Relax-VM module and export it to `output_path`.
    When `with_flat_namespace`, pass the macOS linker flags that
    disable two-level namespace recording.
    """
    import tvm
    from tvm import relax
    from tvm.support import cc as _tvm_cc

    # Minimal Relax function: add two f32 tensors.
    bb = relax.BlockBuilder()
    x = relax.Var("x", relax.TensorStructInfo([4], "float32"))
    y = relax.Var("y", relax.TensorStructInfo([4], "float32"))
    with bb.function("main", [x, y]):
        z = bb.emit(relax.op.add(x, y))
        bb.emit_func_output(z)
    mod = bb.finalize()
    ex = relax.build(mod, "llvm")

    if with_flat_namespace:
        def fcompile(dst, src, extras=None):
            return _tvm_cc.create_shared(
                dst, src,
                options=[
                    "-undefined", "dynamic_lookup",
                    "-Wl,-flat_namespace",
                ],
            )
        ex.export_library(str(output_path), fcompile=fcompile)
    else:
        ex.export_library(str(output_path))


def main() -> int:
    if platform.system() != "Darwin":
        skip(
            "not macOS — flat_namespace is the Linux default; the "
            "workaround is a no-op there"
        )

    try:
        import tvm  # noqa: F401
    except ImportError:
        skip(
            "tvm python package not importable — `pip install "
            "apache-tvm tvm-ffi` to run this test"
        )

    if not probe_binary().is_file():
        skip(
            f"probe binary not built at {probe_binary()} — run "
            "`cargo build --release -p inflect-tvm-kernel "
            "--bin cognition-tvm-dlopen-probe` first"
        )

    if "TVM_LIB_DIR" not in os.environ or "TVM_FFI_LIB_DIR" not in os.environ:
        skip(
            "TVM_LIB_DIR / TVM_FFI_LIB_DIR not set — the probe "
            "needs both to locate libtvm_runtime.dylib + libtvm_ffi.dylib"
        )

    with tempfile.TemporaryDirectory() as workdir:
        workdir = Path(workdir)
        default_so = workdir / "default.so"
        flat_so = workdir / "flat_namespace.so"

        print("exporting default (two-level namespace) module…", file=sys.stderr)
        export_module(default_so, with_flat_namespace=False)
        print("exporting flat-namespace module…", file=sys.stderr)
        export_module(flat_so, with_flat_namespace=True)

        default_rc = run_probe(default_so)
        flat_rc = run_probe(flat_so)

        if default_rc == 0 and flat_rc == 0:
            print(
                "UNEXPECTED PASS: both builds loaded. Either the "
                "workaround is unnecessary here (macOS default "
                "linker behavior changed?) or the default build "
                "already uses flat namespace on this TVM install.",
                file=sys.stderr,
            )
            return 0

        if default_rc != 0 and flat_rc == 0:
            print(
                "PASS: default build failed (as expected), "
                "flat-namespace build loaded. Workaround (a) confirmed.",
                file=sys.stderr,
            )
            return 0

        if default_rc == 0 and flat_rc != 0:
            print(
                "FAIL: flat-namespace build failed while default "
                "loaded — the workaround made things worse.",
                file=sys.stderr,
            )
            return 1

        # Both failed.
        print(
            "FAIL: both builds failed to load. Root cause is not "
            "the linker-namespace issue; investigate probe output.",
            file=sys.stderr,
        )
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
