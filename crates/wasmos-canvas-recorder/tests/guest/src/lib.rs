//! Canvas 2D pilot smoke guest.
//!
//! Imports `browser:canvas-min/canvas@0.1.0` and runs a tiny
//! drawing sequence. The exported `run` returns the number of ops
//! issued (for parity with the Python-side assertion).
//!
//! This is one of two independently-written guests in the pilot: a
//! Rust guest (THIS file) and a Python guest (via
//! `wasmos.canvas` → `_wasmos_canvas_cap` → the same WIT). Both
//! guests execute an EQUIVALENT drawing program; the Rust-side
//! `CanvasRecorder` captures ops from either one; the acceptance
//! test asserts the two op sequences are identical. That identity
//! is the two-layer-architecture claim: one WIT contract, one
//! Rust-side provider, N language runtimes.

wit_bindgen::generate!({
    path: "wit",
    world: "smoke",
    generate_all,
});

use browser::canvas_min::canvas::Context;

struct Component;

impl Guest for Component {
    fn run() -> Result<u32, String> {
        // Equivalent drawing program is executed by the Python
        // guest. KEEP IN SYNC with python/tests/pilot_draw.py.
        let ctx = Context::open();

        ctx.set_fill_style("#336699");
        ctx.set_stroke_style("#aa0000");
        ctx.set_line_width(2.0);

        ctx.clear_rect(0.0, 0.0, 100.0, 100.0);
        ctx.fill_rect(10.0, 10.0, 50.0, 30.0);
        ctx.stroke_rect(70.0, 10.0, 20.0, 20.0);

        ctx.begin_path();
        ctx.move_to(10.0, 60.0);
        ctx.line_to(90.0, 60.0);
        ctx.stroke();

        // 10 ops issued (set-fill-style, set-stroke-style,
        // set-line-width, clear-rect, fill-rect, stroke-rect,
        // begin-path, move-to, line-to, stroke); plus the Open +
        // DropContext bookends recorded by the provider.
        Ok(10)
    }
}

export!(Component);
