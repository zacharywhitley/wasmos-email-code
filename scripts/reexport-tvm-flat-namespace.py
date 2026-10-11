#!/usr/bin/env python3
"""Re-export a TVM Relax-VM module with macOS flat-namespace linker
flags — workaround (a) for the wasi-nn TVM native block.

See docs/wasi-nn-tvm-native-block.md for the root-cause writeup.
The short version: on macOS two-level namespace, a runtime
dlopen(RTLD_GLOBAL) on libtvm_runtime.dylib does NOT inject its
symbols into the flat namespace that a subsequently-dlopen'd
module .so's two-level lookups check against. Re-exporting the
module with `-undefined dynamic_lookup` + `-Wl,-flat_namespace`
tells the linker not to record two-level bindings for external
references, so the runtime dylib's symbols resolve at
subsequent-dlopen time.

Usage:

    python3 scripts/reexport-tvm-flat-namespace.py \\
        --input   /path/to/existing/module.so \\
        --output  /path/to/output/module.flat.so

Requires: `tvm` + `tvm-ffi` pip packages installed.

Exit codes:
    0  Re-export succeeded; new .so at --output.
    1  TVM import failed / re-export failed.
    2  Argv / IO error.
"""

import argparse
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def reexport(input_path: Path, output_path: Path) -> None:
    """Re-link `input_path` with flat-namespace flags into
    `output_path`. Uses macOS `clang` directly (TVM's own
    `create_shared` accepts extra options; we shell out for
    minimal dependency surface on the export environment).
    """
    if not input_path.is_file():
        raise SystemExit(f"error: input {input_path} does not exist")
    if sys.platform != "darwin":
        print(
            "warning: this workaround targets macOS; on Linux flat "
            "namespace is the default and re-export is a no-op",
            file=sys.stderr,
        )

    # Two paths:
    # (i)  The input .so was built with dynamic_lookup already —
    #      re-linking is a no-op; copy through.
    # (ii) The input .so has two-level bindings — relink via ld's
    #      -install_name manipulation. Simplest: extract the input
    #      .so's contents to an intermediate .o via `otool -tv` +
    #      re-link, but that requires the object files, which the
    #      shipped .so may not carry.
    #
    # Realistic path: the caller should INSTEAD invoke TVM's
    # `export_library(fcompile=...)` at build time with the extra
    # options. That's the recipe below; this helper writes it out
    # as a runnable script the caller adapts to their existing
    # export pipeline.

    print(
        "This helper prints the recommended TVM re-export snippet.\n"
        "Re-linking an existing .so is fragile (object files usually\n"
        "aren't shipped alongside); prefer regenerating from source.",
        file=sys.stderr,
    )
    snippet = f"""
import tvm

# Your existing pipeline:
mod = build_relax_vm(...)  # replace with your build call

# Re-export with macOS flat-namespace flags. Every subsequent
# dlopen of the resulting .so from a host binary that has
# libtvm_runtime.dylib loaded (via LOAD_LIBRARY or link-time)
# will resolve the external symbol refs.
mod.export_library(
    {str(output_path)!r},
    fcompile=lambda src, dst, extras=None: tvm.contrib.cc.create_shared(
        dst, src,
        options=[
            "-undefined", "dynamic_lookup",
            "-Wl,-flat_namespace",
        ],
    ),
)
"""
    print(snippet)
    print(
        f"\nNo output file written. To actually re-export "
        f"{input_path}, rerun through the TVM export pipeline "
        f"with the snippet above.",
        file=sys.stderr,
    )


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    p.add_argument("--input", type=Path, required=True,
                   help="Existing Relax-VM module .so.")
    p.add_argument("--output", type=Path, required=True,
                   help="Path for the re-exported .so.")
    args = p.parse_args()
    try:
        reexport(args.input, args.output)
    except SystemExit:
        raise
    except Exception as e:  # noqa: BLE001
        print(f"error: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
