// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 2a — WASI-passthrough clock component.
// See docs/milestone-5-p2a-clock-component.md for the design record.

//! WASI 0.2 component that exports `zenoh:runtime@0.1.0/clock`, backed by
//! direct delegation to `wasi:clocks/monotonic-clock`.
//!
//! Phase 2a's goal is to stamp out a mechanical `zenoh:runtime` interface
//! whose only implementation choice is "call the equivalent WASI host
//! import". The component:
//!
//! 1. Implements the WIT `interface clock` functions (`monotonic-now`,
//!    `sleep`) as free functions on the [`Component`] guest type.
//! 2. `monotonic-now` forwards to [`wasi::clocks::monotonic_clock::now`],
//!    returning the host's nanosecond count unchanged.
//! 3. `sleep(nanos)` builds a `wasi:io/poll.pollable` via
//!    [`wasi::clocks::monotonic_clock::subscribe_duration`] and blocks on
//!    it via [`wasi::io::poll::Pollable::block`]. This is the wasip2
//!    equivalent of `std::thread::sleep` — it yields the wasm task to the
//!    host until the deadline elapses.
//!
//! ## Why the `wasi` crate, not cargo-component-generated WASI imports
//!
//! Two options are documented in the parent brief: (a) declare
//! `import wasi:clocks/monotonic-clock@0.2.x` in `clock-component`'s WIT
//! world and let cargo-component generate bindings; (b) use the crates.io
//! `wasi` crate directly. Both produce the same component-level ABI
//! (WASI 0.2 host imports at `wasi:clocks/monotonic-clock`). This crate
//! picks (b) because:
//!
//!   * The `wasi` crate is one dep and the imports live in code, not in
//!     the WIT surface — mirroring Phase 1's link component (which lets
//!     Rust `std` pull in its incidental wasi:cli / wasi:io / wasi:filesystem
//!     imports rather than declaring them in the world). Consistency
//!     across the two components makes wac composition in Phase 3 easier
//!     to reason about.
//!   * cargo-component 0.21's WIT import resolution for external WASI
//!     packages needs the WASI wits fetched into a `wit/deps/` layout;
//!     the `wasi` crate ships pre-built bindings so we skip that setup.
//!
//! When a `zenoh:runtime/clock` consumer wants to switch to WASI 0.3's
//! native `future<u64>` clock shape, the impl in this file changes; the
//! WIT surface (nanosecond `u64` + synchronous `sleep`) stays.
//!
//! ## No async-to-sync bridge needed
//!
//! Unlike Phase 1's `MemoryLink`, which called `futures_executor::block_on`
//! around `async_channel` futures, this component's synchronous WIT
//! methods map to synchronous WASI calls one-for-one. `now` returns
//! immediately; `subscribe_duration + block` is the canonical WASI 0.2
//! blocking-sleep idiom. No `block_on`, no reactor, no `futures-executor`
//! dep.

// cargo-component generates bindings for the `clock-component` world into
// this module. See ../../wit/clock.wit and ../Cargo.toml
// [package.metadata.component.target].
#[allow(warnings)]
mod bindings;

use bindings::exports::zenoh::runtime::clock::Guest;

/// Zero-sized marker. wit-bindgen's `export!` needs a single type name
/// implementing every `Guest` trait for the world. The `clock` interface
/// has no resources and no per-instance state, so this type carries none.
struct Component;

impl Guest for Component {
    /// Read the host's monotonic clock. WASI's `now()` returns a
    /// nanosecond `Instant` (u64) whose zero point is impl-defined; we
    /// pass it through unchanged. The WIT surface's contract — "two calls
    /// in program order satisfy c2 >= c1" — is exactly what WASI already
    /// guarantees, so no clamping / re-basing is needed on our side.
    fn monotonic_now() -> u64 {
        wasi::clocks::monotonic_clock::now()
    }

    /// Sleep for at least `nanos` nanoseconds. Delegates to
    /// `subscribe_duration + block`; the pollable's `block()` yields the
    /// wasm task to the host scheduler until the deadline elapses. There
    /// is no cross-thread signalling here — WASI 0.2's polling model is
    /// single-threaded and cooperative.
    ///
    /// Edge case: `nanos == 0` still calls `subscribe_duration(0)` and
    /// blocks on the resulting pollable. WASI's contract permits this
    /// and hosts typically resolve it immediately. Skipping the call for
    /// `nanos == 0` would be a caller-visible semantic difference (no
    /// yield to the host); we prefer the "always call through" path so
    /// this component's behaviour matches direct wasi:clocks use.
    fn sleep(nanos: u64) {
        let pollable = wasi::clocks::monotonic_clock::subscribe_duration(nanos);
        pollable.block();
    }
}

// wit-bindgen `export!` wires `Component`'s `Guest` impl into the WIT
// world's canonical ABI exports.
bindings::export!(Component with_types_in bindings);
