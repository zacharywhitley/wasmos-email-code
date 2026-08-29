//! ADR-0029 Phase 3b — positive-path conformance fixture.
//!
//! A minimal cargo-component-produced wasm guest exporting
//! `add(a: s32, b: s32) -> s32`. The conformance suite locates the
//! built `.wasm` at `target/wasm32-wasip1/release/wasmos_runtime_fixture_add.wasm`
//! and drives it through `Instance::call_export` to prove the
//! abstraction handles a real cargo-component artefact end-to-end.
//!
//! Build:
//!
//! ```sh
//! cargo component build -p wasmos-runtime-fixture-add --release
//! ```
//!
//! The conformance check skips gracefully if the built artefact is
//! not on disk (same pattern the sandwich tests
//! `tests/adapter_*_websocket_sandwich.rs` use). See
//! `runtime/conformance/src/checks/fixtures.rs` for the check that
//! consumes this fixture.

// Cargo-component build produces `bindings.rs` in this crate's `src/`
// tree at build time. Native builds do not run `cargo component
// build`, so `bindings.rs` doesn't exist there — the whole surface
// is gated on `target_family = "wasm"` to keep `cargo build
// --workspace` happy on native hosts. Same shape every other
// wasm-guest crate in this workspace uses (examples/guest-demo,
// crates/adapter-{endive,js,wamr}).
#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        // `include!` is relative to this source file (lib.rs), so it
        // picks up `src/bindings.rs` even though we're nested inside
        // `mod component`.
        include!("bindings.rs");
    }

    use bindings::Guest;

    /// The exported `add` implementation. `s32 + s32 -> s32` with
    /// wrapping semantics — WIT `s32` maps to Rust `i32`, and
    /// `i32::wrapping_add` is the natural fit (overflowing the
    /// signed range must not panic; the guest returns the wrapped
    /// value and the caller sees the standard two's-complement
    /// result).
    struct Component;

    impl Guest for Component {
        fn add(a: i32, b: i32) -> i32 {
            a.wrapping_add(b)
        }

        /// Wrap-around sum of every element in `items`. Uses
        /// `i32::wrapping_add` on the fold so an input list whose
        /// values would overflow signed-i32 addition doesn't panic
        /// — the caller sees the standard two's-complement result.
        /// Empty list returns 0. Same overflow-tolerance choice as
        /// [`Self::add`].
        fn sum_list(items: Vec<i32>) -> i32 {
            items.into_iter().fold(0i32, i32::wrapping_add)
        }

        /// Integer division surfacing divide-by-zero as an `Err`
        /// with a stable message string. `i32::MIN / -1` is the
        /// other classic overflow case; `wrapping_div` produces
        /// `i32::MIN` there (two's-complement wrap-around) rather
        /// than panicking, matching the wrapping-arithmetic
        /// discipline used elsewhere in this fixture.
        fn divide(a: i32, b: i32) -> Result<i32, String> {
            if b == 0 {
                Err("division by zero".to_string())
            } else {
                Ok(a.wrapping_div(b))
            }
        }

        /// Linear search returning the first index of `needle` in
        /// `items`, or `None` when the needle is not present. The
        /// return type's `u32` index is the natural width — WIT
        /// `list<T>` length maxes at 2^32-1 by canonical-ABI, so an
        /// index that fits in the list also fits in `u32`.
        fn find(needle: i32, items: Vec<i32>) -> Option<u32> {
            items
                .iter()
                .position(|&v| v == needle)
                .map(|p| p as u32)
        }

        /// Translate `p` by `(dx, dy)` with wrapping arithmetic on
        /// each axis — same overflow discipline as the sibling
        /// scalar exports. Returns a fresh `Point` (records are
        /// value types in WIT; no aliasing/identity concerns).
        fn translate(p: bindings::Point, dx: i32, dy: i32) -> bindings::Point {
            bindings::Point {
                x: p.x.wrapping_add(dx),
                y: p.y.wrapping_add(dy),
            }
        }

        /// Geometric area over the tagged-union `shape`. Each case
        /// exercises a distinct variant-payload marshalling path:
        ///
        ///   - `Circle(r)`         — scalar `f64` payload; πr².
        ///   - `Square(side)`      — scalar `f64` payload; side².
        ///   - `Rectangle((w, h))` — 2-tuple `f64` payload; w * h.
        fn area(s: bindings::Shape) -> f64 {
            match s {
                bindings::Shape::Circle(r) => std::f64::consts::PI * r * r,
                bindings::Shape::Square(side) => side * side,
                bindings::Shape::Rectangle((w, h)) => w * h,
            }
        }

        /// Return `(day-number, initial-letter, is-weekend)` for
        /// `day`. Day numbers are 1-based (Mon = 1). Initials are
        /// the day's ASCII first letter (Tue + Thu share `T`;
        /// Sat + Sun share `S` — deliberate; the goal is to
        /// exercise `Value::Char`, not distinguish days).
        fn describe_day(day: bindings::Weekday) -> (u8, char, bool) {
            use bindings::Weekday::*;
            let n: u8 = match day {
                Mon => 1, Tue => 2, Wed => 3, Thu => 4,
                Fri => 5, Sat => 6, Sun => 7,
            };
            let initial: char = match day {
                Mon => 'M', Tue => 'T', Wed => 'W', Thu => 'T',
                Fri => 'F', Sat => 'S', Sun => 'S',
            };
            let weekend = matches!(day, Sat | Sun);
            (n, initial, weekend)
        }

        /// Numeric mash-up touching every remaining primitive
        /// integer/float width. Widening to i64 before summing
        /// keeps the return value well-defined against typical
        /// inputs (avoids signed overflow when the caller picks
        /// max-ish s8/s16 values); the u16/u64 arms cast
        /// losslessly. The f32 result is `f * 2.0` — a
        /// bit-exact multiplication for any finite `f` whose
        /// doubled value stays in-range, so the check can
        /// assert exact equality.
        #[allow(clippy::too_many_arguments)]
        fn mix_numeric(a: i8, b: i16, c: i64, d: u16, e: u64, f: f32) -> (i64, f32) {
            let sum = (a as i64)
                .wrapping_add(b as i64)
                .wrapping_add(c)
                .wrapping_add(d as i64)
                .wrapping_add(e as i64);
            (sum, f * 2.0)
        }

        // Phase 6.2.d.1 wasmos-native e2e — guest driver over the
        // host-imported `provider` interface. Resolves an instance
        // by id, calls invoke on the returned resource handle,
        // threads the payload bytes through. Exercises the full
        // host-resource round-trip on the guest side: receives a
        // Resource<Instance> from resolve(), passes it back to
        // invoke() where the host's HostCall dispatches
        // [method]instance.invoke.
        fn drive_provider(
            id: String,
            method: String,
            payload: Vec<u8>,
        ) -> Result<Vec<u8>, String> {
            let inst = bindings::provider::resolve(&id)?;
            inst.invoke(&method, &payload)
        }
    }

    // Phase 5.2 — guest-side impl of the `counters` interface's
    // exported resource. Wasm is single-threaded per instance, so
    // Cell<i32> is enough for the shared-mutable-state contract
    // methods have (`&self` receivers + increment mutates).
    pub struct CounterImpl {
        value: std::cell::Cell<i32>,
    }

    impl bindings::exports::counters::GuestCounter for CounterImpl {
        fn new(initial: i32) -> Self {
            CounterImpl { value: std::cell::Cell::new(initial) }
        }

        fn value(&self) -> i32 {
            self.value.get()
        }

        fn increment(&self) -> i32 {
            let v = self.value.get().wrapping_add(1);
            self.value.set(v);
            v
        }
    }

    impl bindings::exports::counters::Guest for Component {
        type Counter = CounterImpl;

        fn make_counter(initial: i32) -> bindings::exports::counters::Counter {
            bindings::exports::counters::Counter::new(CounterImpl {
                value: std::cell::Cell::new(initial),
            })
        }

        fn sum_counters(
            a: bindings::exports::counters::Counter,
            b: bindings::exports::counters::Counter,
        ) -> i32 {
            let av = a.get::<CounterImpl>().value.get();
            let bv = b.get::<CounterImpl>().value.get();
            av.wrapping_add(bv)
        }
    }

    bindings::export!(Component with_types_in bindings);
}
