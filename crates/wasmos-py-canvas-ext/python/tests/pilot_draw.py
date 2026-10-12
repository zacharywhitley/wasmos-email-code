"""Pilot drawing — Python side of the two-layer-architecture
cross-language test.

Must execute the EXACT same sequence as the Rust guest in
``crates/wasmos-canvas-recorder/tests/guest/src/lib.rs``. The host-
side recorder captures the op sequence; the acceptance test asserts
Python and Rust produce IDENTICAL sequences, modulo the resource
rep (which the recorder allocates monotonically per invocation).

Exits 0 on success, 1 on failure.
"""

from __future__ import annotations

import sys

from wasmos import canvas


def main() -> int:
    with canvas.open() as ctx:
        ctx.fill_style = "#336699"
        ctx.stroke_style = "#aa0000"
        ctx.line_width = 2.0

        ctx.clear_rect(0, 0, 100, 100)
        ctx.fill_rect(10, 10, 50, 30)
        ctx.stroke_rect(70, 10, 20, 20)

        with ctx.path() as p:
            p.move_to(10, 60)
            p.line_to(90, 60)
            p.stroke()

    sys.stdout.write("pilot_draw: ok\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
