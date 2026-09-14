//! Componentized `wasi:clocks/monotonic-clock@0.3` +
//! `wasi:clocks/system-clock@0.3` implemented on top of
//! `wasip2:host/primitives` (sync) + `wasmos:runtime/timers` (real
//! async sleep via cap).
//!
//! Async wait-until / wait-for use wit-bindgen 0.42's `async: true`
//! macro option — trait methods emit as `async fn` and delegate to
//! the imported timers cap.

#![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "adapter",
        path: "wit",
        generate_all,
    });

    use exports::wasi::clocks::monotonic_clock::Guest as MonotonicGuest;
    use exports::wasi::clocks::system_clock::{Guest as SystemGuest, Instant};
    use wasip2::host::primitives as host;
    use wasmos::runtime::timers as timers_cap;

    pub(super) struct Component;

    impl MonotonicGuest for Component {
        fn now() -> u64 {
            host::clock_monotonic_now_ns()
        }

        fn get_resolution() -> u64 {
            host::clock_monotonic_resolution_ns()
        }

        async fn wait_until(when: u64) {
            let _ = timers_cap::wait_until_nanos(when);
        }

        async fn wait_for(how_long: u64) {
            let _ = timers_cap::wait_for_nanos(how_long);
        }
    }

    const NANOS_PER_SEC: u64 = 1_000_000_000;

    impl SystemGuest for Component {
        fn now() -> Instant {
            let ns = host::clock_wall_now_ns();
            Instant {
                seconds: (ns / NANOS_PER_SEC) as i64,
                nanoseconds: (ns % NANOS_PER_SEC) as u32,
            }
        }

        fn get_resolution() -> u64 {
            1
        }
    }

    export!(Component);
}
