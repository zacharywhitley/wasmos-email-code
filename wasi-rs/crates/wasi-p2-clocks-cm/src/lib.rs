//! Componentized `wasi:clocks/monotonic-clock@0.2` and
//! `wasi:clocks/wall-clock@0.2` implemented on top of
//! `wasip2:host/primitives`.
//!
//! Compiles to a core cdylib that, once run through
//! `wasm-tools component new`, becomes a real Component Model
//! component satisfying an application component's
//! `import wasi:clocks/monotonic-clock@0.2.x` +
//! `import wasi:clocks/wall-clock@0.2.x`.
//!
//! ## Subscribe-* is intentionally unimplemented
//!
//! `subscribe-instant` and `subscribe-duration` on monotonic-clock
//! return a `wasi:io/poll.pollable`. Constructing an imported resource
//! requires a runtime that can lower a poll handle — the JVM sandwich
//! has no such runtime yet — so both bodies trap. The two exports
//! downstream code actually wants on the JVM (`now`, `resolution`) are
//! straight bounces into the corresponding host primitives.

// See wasi-p2-random-cm/src/lib.rs for the rationale on this
// crate-level allow set — it silences noise from wit-bindgen's
// generated tree without weakening lints on the manual impl below.
#![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]

// See wasi-p2-random-cm/src/lib.rs for the rationale on the
// wasm-only cfg gate.
#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "adapter",
        path: "wit",
        generate_all,
    });

    use exports::wasi::clocks::monotonic_clock::{Guest as MonotonicGuest, Pollable};
    use exports::wasi::clocks::wall_clock::{Datetime, Guest as WallGuest};
    use wasip2::host::primitives as host;

    pub(super) struct Component;

    // -----------------------------------------------------------------
    // monotonic-clock
    // -----------------------------------------------------------------

    impl MonotonicGuest for Component {
        fn now() -> u64 {
            host::clock_monotonic_now_ns()
        }

        fn resolution() -> u64 {
            host::clock_monotonic_resolution_ns()
        }

        fn subscribe_instant(_when: u64) -> Pollable {
            unimplemented!(
                "wasi-p2-clocks-cm: subscribe-instant needs a pollable-capable runtime; \
                 the JVM sandwich does not provide one yet"
            );
        }

        fn subscribe_duration(_when: u64) -> Pollable {
            unimplemented!(
                "wasi-p2-clocks-cm: subscribe-duration needs a pollable-capable runtime; \
                 the JVM sandwich does not provide one yet"
            );
        }
    }

    // -----------------------------------------------------------------
    // wall-clock
    // -----------------------------------------------------------------

    const NANOS_PER_SEC: u64 = 1_000_000_000;

    impl WallGuest for Component {
        fn now() -> Datetime {
            let ns = host::clock_wall_now_ns();
            Datetime {
                seconds: ns / NANOS_PER_SEC,
                nanoseconds: (ns % NANOS_PER_SEC) as u32,
            }
        }

        fn resolution() -> Datetime {
            // wasip2:host/primitives does not (yet) expose a wall-clock
            // resolution primitive. Nanosecond-resolution wall clocks
            // are the norm on modern JVMs, so report 1 ns.
            Datetime {
                seconds: 0,
                nanoseconds: 1,
            }
        }
    }

    export!(Component);
}
