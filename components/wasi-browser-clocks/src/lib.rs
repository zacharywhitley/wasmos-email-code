//! wasi:clocks implementor over wasmos:browser/clock.
//!
//! Exports `wasi:clocks/wall-clock@0.2.12` + `monotonic-clock@0.2.12`
//! by importing `wasmos:browser/clock@0.1.0`.
//!
//! The import boundary is the only JS seam.  Every unit conversion
//! (ns → datetime split, resolution → monotonic duration) lives in
//! Rust here.

#![no_std]

wit_bindgen::generate!({
    world: "clocks",
    path: "wit",
    generate_all,
});

use exports::wasi::clocks::{monotonic_clock, wall_clock};
use wasmos::browser::clock as browser;

struct Component;

impl wall_clock::Guest for Component {
    fn now() -> wall_clock::Datetime {
        let ns = browser::wall_now_ns();
        wall_clock::Datetime {
            seconds: ns / 1_000_000_000,
            nanoseconds: (ns % 1_000_000_000) as u32,
        }
    }

    fn resolution() -> wall_clock::Datetime {
        // Browser wall clock resolves at ~1 ms (Date.now granularity).
        wall_clock::Datetime {
            seconds: 0,
            nanoseconds: 1_000_000,
        }
    }
}

impl monotonic_clock::Guest for Component {
    fn now() -> monotonic_clock::Instant {
        browser::monotonic_now_ns()
    }

    fn resolution() -> monotonic_clock::Duration {
        browser::monotonic_resolution_ns()
    }

    // subscribe-instant + subscribe-duration return `pollable` which
    // is a wasi:io/poll resource.  Phase 2.4 wires those once
    // wasi-browser-io exports the pollable type we share.  For now
    // the composed artifacts we target (detect, segment, ocr) do
    // not import the subscribe arms — the 2-slot variant is
    // sufficient.  Add implementations in a Phase 2.4-paired
    // commit.
    fn subscribe_instant(_when: monotonic_clock::Instant) -> monotonic_clock::Pollable {
        unimplemented!("subscribe-instant: wired in Phase 2.4 with wasi-browser-io")
    }

    fn subscribe_duration(_when: monotonic_clock::Duration) -> monotonic_clock::Pollable {
        unimplemented!("subscribe-duration: wired in Phase 2.4 with wasi-browser-io")
    }
}

export!(Component);
