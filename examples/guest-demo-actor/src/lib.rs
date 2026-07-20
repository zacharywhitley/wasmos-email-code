//! Reference actor-shaped control-plane guest.
//!
//! Demonstrates the full contract:
//! * `lifecycle.init` — reads its granted caps + args + a "policy"
//!   artifact from bootstrap.
//! * `lifecycle.handle` — echoes each message with a call count prefix.
//! * `lifecycle.shutdown` — no-op; state cleanup is automatic.
//! * `inspect.*` — reports name / uptime / a static guest list /
//!   metrics (JSON string).

#[allow(warnings)]
mod bindings;

use bindings::exports::host::control_plane::inspect::{
    Guest as InspectGuest, GuestState, GuestSummary,
};
use bindings::exports::host::control_plane::lifecycle::Guest as LifecycleGuest;
use bindings::host::bootstrap::bootstrap;
use bindings::host::caps::caps;

// wit-bindgen doesn't hand us a mutable static without unsafe; the
// component-model instance is single-threaded per store so a
// std::cell::RefCell in a thread_local is enough. We use a raw
// static + unsafe for a minimum-deps demo.
static mut CALL_COUNT: u32 = 0;
static mut INITIALIZED: bool = false;

struct Component;

impl LifecycleGuest for Component {
    fn init() -> Result<(), String> {
        // Fail-fast on required caps. If the operator forgot to grant
        // wasi-p2, this returns a clean error instead of dying later.
        // (Demo requires nothing; showing the pattern.)
        let _ = caps::granted();
        let _ = bootstrap::args();
        // Optionally read a "policy" artifact if the embedder passed one.
        let _ = bootstrap::get_artifact("policy");
        unsafe { INITIALIZED = true; }
        Ok(())
    }

    fn handle(msg: Vec<u8>) -> Result<Vec<u8>, String> {
        unsafe { CALL_COUNT += 1; }
        let s = std::str::from_utf8(&msg).unwrap_or("<non-utf8>");
        let n = unsafe { CALL_COUNT };
        Ok(format!("#{n}: {s}").into_bytes())
    }

    fn shutdown() {
        // Nothing to flush; component state drops naturally.
    }
}

impl InspectGuest for Component {
    fn name() -> String {
        "demo-actor".into()
    }

    fn uptime_secs() -> u64 {
        // Demo doesn't track wall time (no wasi:clocks import here);
        // report the call count as a rough activity signal.
        unsafe { CALL_COUNT as u64 }
    }

    fn guest_count() -> u32 {
        // Demo has no nested guests. Show 0.
        0
    }

    fn list_guests() -> Vec<GuestSummary> {
        // One synthetic entry so the CLI's --inspect can render
        // something meaningful.
        vec![GuestSummary {
            id: "self".into(),
            name: "demo-actor-self".into(),
            state: if unsafe { INITIALIZED } { GuestState::Running } else { GuestState::Starting },
            uptime_secs: unsafe { CALL_COUNT as u64 },
        }]
    }

    fn metrics() -> String {
        let n = unsafe { CALL_COUNT };
        format!("{{\"call_count\":{n}}}")
    }
}

bindings::export!(Component with_types_in bindings);
