//! S12 fixture — the supervision **policy** as a wasm component.
//!
//! Implements `girder:control` (docs/S12-control-plane-as-wasm-actor.md). The
//! native supervisor calls `on_child_exit` once per child failure; this guest
//! returns the decision (`restart` / `escalate`) and the host carries it out.
//! The decision *rule* lives here, in wasm; the host owns the restart count
//! (passed in) and the restart mechanism. This proves the S12 thesis on the
//! coldest, simplest decision: a wasm component governs supervision while the
//! data plane stays native.
//!
//! Policy (v1):
//!   - `supervisor-killed` → always `escalate` (never fight an operator kill).
//!   - everything else → `restart` while `restarts <= limit`, then `escalate`.
//! The limit is set from `init` args (first byte), defaulting to 2.
#[allow(warnings)]
mod bindings;

use core::sync::atomic::{AtomicU32, Ordering};

use bindings::girder::control::types::FailureClass;
use bindings::{ChildExit, Decision, Guest};

/// Restart-intensity limit. Configurable via `init` args; `2` by default. An
/// atomic keeps the guest free of `unsafe`/`Mutex` (wasm is single-threaded,
/// but this is also simply the cleanest expression of a single config cell).
static LIMIT: AtomicU32 = AtomicU32::new(2);

struct Component;

impl Guest for Component {
    fn init(args: Vec<u8>) -> Result<(), String> {
        if let Some(&limit) = args.first() {
            LIMIT.store(limit as u32, Ordering::Relaxed);
        }
        Ok(())
    }

    fn on_child_exit(exit: ChildExit) -> Decision {
        match exit.failure {
            // An operator/supervisor kill is policy, not a fault — do not
            // restart against it.
            FailureClass::SupervisorKilled => Decision::Escalate,
            // Bounded restart intensity: the host's running count crossing the
            // policy limit is what flips restart → escalate.
            _ => {
                if exit.restarts > LIMIT.load(Ordering::Relaxed) {
                    Decision::Escalate
                } else {
                    Decision::Restart
                }
            }
        }
    }
}

bindings::export!(Component with_types_in bindings);
