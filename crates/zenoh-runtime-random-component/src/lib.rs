// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 2a — WASI-passthrough random component.
// See docs/milestone-5-p2a-random-component.md for the landing record.

//! WASI 0.2 component that exports `zenoh:runtime@0.1.0/random` by
//! delegating every call to `wasi:random/random`.
//!
//! Zero state, zero logic beyond ABI translation. The component is a
//! ~30-line proof that the WASI-passthrough pattern outlined in
//! `docs/wasi-capability-map.md` §4a fits cleanly into the component-
//! model surface — a Zenoh session component wiring `zenoh:runtime/random`
//! to this provider gets `wasi:random/random`-quality randomness with no
//! extra plumbing.
//!
//! ## Why no WIT-level `import wasi:random/random`
//!
//! We could declare `import wasi:random/random@0.2.4;` in the
//! `random-component` world and let cargo-component generate typed
//! bindings for both sides. That's what a Phase-3 session component will
//! do when it imports `zenoh:runtime/random`. Here it would only add a
//! second copy of bindings for the same interface: the `wasi` crate
//! already generates them ahead of time (via its own build script) and
//! exposes them at `wasi::random::random::{get_random_bytes,
//! get_random_u64}`. Using the crate keeps this file to ~30 lines.
//!
//! When the guest is compiled and cargo-component runs `wasm-tools
//! component new` on the core module, the raw `import "wasi:random/
//! random"` symbols the `wasi` crate emitted at the core-module level get
//! lifted into a component-level `import wasi:random/random` — see the
//! composed component's WIT (`wasm-tools component wit target/.../
//! zenoh_runtime_random_component.wasm`) for the concrete result.

// cargo-component generates bindings for the `random-component` world
// into this module. See ../../wit/random.wit and ../Cargo.toml
// [package.metadata.component.target].
#[allow(warnings)]
mod bindings;

use bindings::exports::zenoh::runtime::random::Guest;

/// Zero-sized marker; wit-bindgen's `export!` needs a single type name
/// implementing every `Guest` trait for the world. The `random` interface
/// has no resources, so there is nothing else to name.
struct Component;

impl Guest for Component {
    fn fill(count: u32) -> Vec<u8> {
        // `wasi:random/random.get-random-bytes` takes a `u64` count and
        // returns a `list<u8>` of exactly that length. Widen u32→u64 for
        // the WASI call; the WIT surface uses u32 to match the shape of
        // `zenoh_wasm_runtime::Random::fill`'s `&mut [u8]` (whose length
        // fits comfortably in u32 for every reasonable Zenoh payload).
        wasi::random::random::get_random_bytes(u64::from(count))
    }

    fn next_u64() -> u64 {
        // Direct passthrough. `wasi:random/random.get-random-u64` promises
        // the same cryptographic quality as `get-random-bytes`, so callers
        // needing an 8-byte nonce avoid the canonical-ABI cost of a
        // `list<u8>` return.
        wasi::random::random::get_random_u64()
    }
}

// wit-bindgen `export!` wires the trait above into the WIT world's
// canonical ABI exports.
bindings::export!(Component with_types_in bindings);
