#!/usr/bin/env python3
"""Splice optimized core-wasm module bodies into a component's WAT.

Binaryen 131 (`wasm-opt`) cannot parse the Component Model wrapper
directly — it aborts with `this looks like a wasm component, which
Binaryen does not support yet`
(https://github.com/WebAssembly/binaryen/issues/6728). To still get the
`-Oz` shrink on the core modules a Component Model wrapper embeds, the
`just optimize-vendored-wasm` recipe:

  1. Unbundles the top-level core modules via `wasm-tools component
     unbundle` into standalone `*.wasm` files.
  2. Optimizes each extracted module with `wasm-opt -Oz`.
  3. Re-prints both the component and each optimized module to WAT and
     invokes this script to swap the module bodies back in.
  4. Re-encodes the spliced WAT to a binary component with
     `wasm-tools parse`.

`wasm-tools` supports a `binary` form only for standalone `(module ...)`
files, not for `(core module ...)` blocks inside a component, so the
splice happens in the textual form.

Usage:

    splice-optimized-wasm-modules.py \\
        --component <component-full.wat> \\
        --out       <spliced.wat> \\
        --replace   <index>=<optimized-module.wat> \\
        [--replace  <index>=<...>] ...

`<index>` is the 0-based ordinal position of the target `(core module
...)` block at the top level of the component — the same `(;N;)` id
`wasm-tools print` emits. Modules nested inside sub-components are not
touched because their headers are indented deeper than two spaces.
"""

from __future__ import annotations

import argparse
import re
import sys
from typing import Iterator


TOP_LEVEL_CORE_MODULE_RE = re.compile(r"^  \(core module\b")
STANDALONE_MODULE_RE = re.compile(r"^\s*\(module\b")


def _balanced_block_end(lines: list[str], start: int) -> int:
    """Return the line index of the `)` that closes the s-expression opened at `lines[start]`.

    Tracks paren depth from the opening `(` on `lines[start]`, honoring
    WAT string literals (backslash-escaped) so parens inside `"..."`
    payloads don't perturb depth. Raises SystemExit on unbalanced input.
    """
    depth = 0
    in_string = False
    escape = False
    for i in range(start, len(lines)):
        for ch in lines[i]:
            if in_string:
                if escape:
                    escape = False
                elif ch == "\\":
                    escape = True
                elif ch == '"':
                    in_string = False
                continue
            if ch == '"':
                in_string = True
            elif ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
                if depth == 0:
                    return i
    raise SystemExit("error: unbalanced parens; could not find matching `)`")


def find_top_level_core_modules(lines: list[str]) -> list[tuple[int, int, int]]:
    """Return `[(ordinal, start_line, end_line), ...]` for each `(core module ...)` at the component's top level."""
    blocks: list[tuple[int, int, int]] = []
    i = 0
    while i < len(lines):
        if TOP_LEVEL_CORE_MODULE_RE.match(lines[i]):
            end = _balanced_block_end(lines, i)
            blocks.append((len(blocks), i, end))
            i = end + 1
        else:
            i += 1
    return blocks


def extract_standalone_module_body(lines: list[str]) -> list[str]:
    """Return the body lines strictly inside the outer `(module ...)` wrapper."""
    start = next((i for i, l in enumerate(lines) if STANDALONE_MODULE_RE.match(l)), None)
    if start is None:
        raise SystemExit("error: standalone module WAT has no `(module` line")
    end = _balanced_block_end(lines, start)
    return lines[start + 1:end]


def _parse_replace_specs(specs: list[str]) -> dict[int, str]:
    out: dict[int, str] = {}
    for spec in specs:
        if "=" not in spec:
            raise SystemExit(f"error: --replace expects `index=path`, got {spec!r}")
        idx_str, path = spec.split("=", 1)
        out[int(idx_str)] = path
    return out


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--component", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument(
        "--replace",
        action="append",
        required=True,
        help="index=path.wat (0-based ordinal of target core module)",
    )
    args = ap.parse_args()

    replacements = _parse_replace_specs(args.replace)

    with open(args.component, "r") as f:
        comp_lines = f.readlines()

    blocks = find_top_level_core_modules(comp_lines)
    if not blocks:
        raise SystemExit("error: no top-level `(core module ...)` blocks in component WAT")

    max_idx = max(idx for idx, _, _ in blocks)
    for idx in replacements:
        if not (0 <= idx <= max_idx):
            raise SystemExit(f"error: --replace index {idx} out of range 0..{max_idx}")

    # Splice back-to-front so earlier line indices stay valid.
    out_lines = comp_lines[:]
    for idx, start, end in reversed(blocks):
        if idx not in replacements:
            continue
        with open(replacements[idx], "r") as f:
            body = extract_standalone_module_body(f.readlines())
        out_lines = out_lines[:start + 1] + body + out_lines[end:]

    with open(args.out, "w") as f:
        f.writelines(out_lines)

    sys.stderr.write(
        f"spliced {len(replacements)} of {len(blocks)} top-level core module(s)\n"
    )


if __name__ == "__main__":
    main()
