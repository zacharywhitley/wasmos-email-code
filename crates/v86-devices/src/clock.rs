//! Virtual clock for the emulated guest.
//!
//! Two sources feed the same monotonic counter:
//!
//! * **Instruction counter** (primary).  When the guest is running
//!   x86 code, virtual time advances in proportion to instructions
//!   retired (`INSNS_PER_MS`).  A wall-clock spike in the host
//!   (tokio scheduling, wasi-sockets poll, gc pause) causes zero
//!   instructions to retire, and therefore zero virtual time to
//!   pass — the guest is perfectly isolated from host jitter.
//!
//! * **Wall-clock fallback**.  When the guest halts (Linux's idle
//!   loop HLTs waiting for a timer interrupt), instructions stop
//!   retiring entirely.  If the clock only advanced on instructions
//!   we'd deadlock: no instructions ⇒ no time ⇒ no PIT tick ⇒ no
//!   wake.  To break the cycle the clock falls back to a *capped*
//!   wall-clock advance whenever the instruction counter hasn't
//!   moved since the previous call.  The cap is small enough that
//!   wall-clock spikes during a HLT can't run away, but large
//!   enough that the PIT wakes up at a reasonable rate.
//!
//! ### Why this matters
//!
//! Earlier revisions used `wall * 10_000` as the only time source.
//! That worked for BIOS and Linux boot but any host-side wall-clock
//! jitter got amplified 10 000× and showed up as multi-second jumps
//! to userspace.  Userspace timeouts (`wget -T 30`) tripped within
//! a handful of main_loop iterations, making real TCP bridge
//! behaviour impossible to validate end-to-end.  The instruction-
//! counter source fixes that.

use std::sync::Mutex;
use std::time::Instant;

use v86_core::cpu::global_pointers;

/// Instructions-per-virtual-millisecond while the guest is running.
/// 100 000 ≈ 100 MIPS, plausible for a legacy-Pentium-class x86.
const INSNS_PER_MS: f64 = 100_000.0;

/// Maximum virtual milliseconds a halted-CPU `now_ms` call may add
/// by falling back to wall-clock.  Keeps wall-clock jitter from
/// running away when the guest is idle and the PIT is dispatching.
/// 1 ms is enough to wake the PIT at 18.2 Hz within a few calls.
const HALT_MAX_MS: f64 = 1.0;

/// Real-time wall-clock scale applied during HALT fallback.  Unlike
/// the old global scale, this one is small and only active while
/// the guest is halted — it's tuned to wake the PIT promptly.
const HALT_TIME_SCALE: f64 = 10.0;

struct State {
    virt_ms: f64,
    last_insns: Option<u32>,
    last_wall: Option<Instant>,
}

static STATE: Mutex<State> = Mutex::new(State {
    virt_ms: 0.0,
    last_insns: None,
    last_wall: None,
});

/// Current virtual milliseconds.  See module doc for the dual
/// instruction-counter / wall-clock-fallback scheme.
pub fn now_ms() -> f64 {
    // Safety: instruction_counter is a `*mut u32` at a hardcoded
    // wasm linear-memory address (664), bumped on every
    // interpreter instruction retirement.
    let current_insns = unsafe { *global_pointers::instruction_counter };
    let now_wall = Instant::now();
    let mut state = STATE.lock().unwrap();

    if let (Some(prev_insns), Some(prev_wall)) = (state.last_insns, state.last_wall) {
        let delta_insns = current_insns.wrapping_sub(prev_insns);
        if delta_insns != 0 {
            // Running — advance by instruction delta.
            state.virt_ms += (delta_insns as f64) / INSNS_PER_MS;
        } else {
            // Halted — fall back to a small capped wall-clock tick.
            let dt_wall_ms =
                now_wall.saturating_duration_since(prev_wall).as_secs_f64() * 1000.0;
            let dt_virt = (dt_wall_ms * HALT_TIME_SCALE).min(HALT_MAX_MS);
            state.virt_ms += dt_virt;
        }
    }
    state.last_insns = Some(current_insns);
    state.last_wall = Some(now_wall);
    state.virt_ms
}

/// Run `f` with the virtual clock "frozen" across a wasi-sockets
/// call.  With the instruction-counter source this is nearly a no-op
/// (no instructions run during a blocked host call, so the clock
/// naturally stays still), but we keep the helper for parity with
/// earlier revisions and for intent-documentation at call sites.
/// We also re-anchor `last_wall` on exit so a long host call
/// doesn't trigger a big HALT fallback on the next `now_ms` read.
pub fn with_clock_frozen<R>(f: impl FnOnce() -> R) -> R {
    let r = f();
    let mut state = STATE.lock().unwrap();
    state.last_wall = Some(Instant::now());
    r
}
