//! S12 fixture — the supervision **policy** as a wasm component, now able to
//! *drive* the host (#2b), not just advise.
//!
//! Implements `girder:control` and imports `girder:host/ctl`
//! (docs/S12-control-plane-as-wasm-actor.md). On a child failure the native
//! supervisor calls `on_child_exit`; this guest:
//!   1. if the failed child belongs to a configured **one-for-all group**,
//!      restarts its *siblings* by calling `host.restart(name)` — the control
//!      plane driving mechanism, the faithful `girder:host` inversion; then
//!   2. returns the class-aware restart-vs-escalate decision for the failed
//!      child itself (the host carries it out).
//!
//! Config via `init` args (UTF-8 `key=value;...`):
//!   - `limit=N`  — trap restart-intensity limit (default 2).
//!   - `group=a,b,c` — the one-for-all group (default empty = plain one-for-one).
//!   - `requires=d1,d2` — dependencies that must be live (queried via
//!     `host.is-up`); if any is down, restarting is futile so the policy
//!     escalates (a runtime-info-driven decision).
//!
//! Policy for the failed child: a down dependency escalates; otherwise traps
//! are retryable up to the limit, and resource-exhausted / deadline-exceeded /
//! supervisor-killed escalate at once.
#[allow(warnings)]
mod bindings;

use core::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use bindings::girder::control::types::FailureClass;
use bindings::girder::host::ctl;
use bindings::{ChildExit, Decision, Guest};

/// Trap restart-intensity limit (configurable via `init`).
static LIMIT: AtomicU32 = AtomicU32::new(2);
/// One-for-all group members (configurable via `init`); empty = one-for-one.
static GROUP: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Dependencies that must be live for a restart to be worthwhile (queried via
/// `host.is-up`); empty = no dependency gating.
static REQUIRES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Parse a comma-separated list value, trimming and dropping empties.
fn parse_list(v: &str) -> Vec<String> {
    v.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

struct Component;

impl Guest for Component {
    fn init(args: Vec<u8>) -> Result<(), String> {
        let Ok(text) = String::from_utf8(args) else {
            // Non-text args (e.g. a legacy single limit byte) → keep defaults.
            return Ok(());
        };
        for part in text.split(';') {
            let part = part.trim();
            if let Some(v) = part.strip_prefix("limit=") {
                if let Ok(n) = v.trim().parse::<u32>() {
                    LIMIT.store(n, Ordering::Relaxed);
                }
            } else if let Some(v) = part.strip_prefix("group=") {
                *GROUP.lock().unwrap() = parse_list(v);
            } else if let Some(v) = part.strip_prefix("requires=") {
                *REQUIRES.lock().unwrap() = parse_list(v);
            }
        }
        Ok(())
    }

    fn on_child_exit(exit: ChildExit) -> Decision {
        // Runtime-info (#2c, host.is-up): if a required dependency is down,
        // restarting into a broken graph is futile — escalate. Queries the live
        // topology through the host before deciding anything else.
        {
            let requires = REQUIRES.lock().unwrap();
            if requires.iter().any(|dep| !ctl::is_up(dep)) {
                return Decision::Escalate;
            }
        }

        // #2b one-for-all: if the failed child is in a configured group, drive
        // the host to restart its siblings. A deliberate restart of a sibling
        // does not re-enter on_child_exit, so there is no cascade storm.
        {
            let group = GROUP.lock().unwrap();
            if group.iter().any(|m| m == &exit.name) {
                for sibling in group.iter() {
                    if sibling != &exit.name {
                        ctl::restart(sibling);
                    }
                }
            }
        }

        // Class-aware decision for the failed child itself (the host executes).
        match exit.failure {
            FailureClass::Trap => {
                if exit.restarts > LIMIT.load(Ordering::Relaxed) {
                    Decision::Escalate
                } else {
                    Decision::Restart
                }
            }
            FailureClass::ResourceExhausted
            | FailureClass::DeadlineExceeded
            | FailureClass::SupervisorKilled => Decision::Escalate,
        }
    }
}

bindings::export!(Component with_types_in bindings);
