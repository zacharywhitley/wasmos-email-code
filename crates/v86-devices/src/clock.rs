//! Monotonic clock source for the device models.
//!
//! We keep our own monotonic counter — initialized once at startup — so
//! every caller (PIT, port 0x61, microtick hostcall, run_hardware_timers)
//! sees a consistent view of time. In this wasip2 component, std::time::
//! Instant maps to wasi:clocks/monotonic-clock, which wasmtime 43.0.0
//! implements for the cli command world.
//!
//! The interpreter runs x86 instructions roughly 50–100× slower than real
//! hardware, so 1 second of wall time is nowhere near 1 second of guest
//! time. We apply a speed multiplier to the emitted "milliseconds" so the
//! guest sees more virtual time per real-time-interval than a literal
//! monotonic-clock reading would give — otherwise BIOS/OS wait loops that
//! expect PIT ticks at 18.2 Hz time out or just take forever to progress.

use std::sync::OnceLock;
use std::time::Instant;

static EPOCH: OnceLock<Instant> = OnceLock::new();

/// Virtual time runs `TIME_SCALE` times faster than real wall-clock time.
/// Tuned so BIOS PIT waits complete within a handful of main_loop cycles.
const TIME_SCALE: f64 = 10_000.0;

fn epoch() -> Instant {
    *EPOCH.get_or_init(Instant::now)
}

/// Virtual milliseconds since the first call to `epoch()`.
pub fn now_ms() -> f64 {
    let e = epoch();
    let delta = Instant::now().saturating_duration_since(e);
    delta.as_secs_f64() * 1000.0 * TIME_SCALE
}
