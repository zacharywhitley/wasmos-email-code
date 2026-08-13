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
//!   - `group=a,b,c` — the supervision group, in start order (default empty =
//!     plain one-for-one).
//!   - `strategy=one-for-all|rest-for-one` — how a group member's failure
//!     fans out (default `one-for-all`): one-for-all restarts every other
//!     member; rest-for-one restarts only the members started *after* the
//!     failed one (its successors in `group` order).
//!   - `requires=d1,d2` — dependencies that must be live (queried via
//!     `host.is-up`); if any is down, restarting is futile so the policy
//!     escalates (a runtime-info-driven decision).
//!   - `tick=N` — request a proactive `tick` every N ms (`host.set-timer`).
//!   - `restart-on-tick=a,b` — on each `tick`, restart these actors (a
//!     scheduled / rolling restart, independent of any failure).
//!   - `deliver=trigger,target,payload` — when `trigger` fails, send a
//!     fire-and-forget message (`host.deliver`) carrying `payload` to `target`
//!     (the control plane notifying an actor).
//!   - `instantiate=trigger,template,name` — when `trigger` fails, spawn a new
//!     actor `name` from `template` (`host.instantiate`) — e.g. a standby.
//!
//! Policy for the failed child: a down dependency escalates; otherwise traps
//! are retryable up to the limit, and resource-exhausted / deadline-exceeded /
//! supervisor-killed escalate at once.
#[allow(warnings)]
mod bindings;

use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::sync::Mutex;

use bindings::exports::girder::control::control_lifecycle::{ChildExit, Decision, Guest};
use bindings::girder::control::types::FailureClass;
use bindings::girder::host::ctl;

/// Trap restart-intensity limit (configurable via `init`).
static LIMIT: AtomicU32 = AtomicU32::new(2);
/// Supervision group members in start order (configurable via `init`); empty =
/// one-for-one.
static GROUP: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Group fan-out strategy: [`STRAT_ONE_FOR_ALL`] (default) or
/// [`STRAT_REST_FOR_ONE`].
static STRATEGY: AtomicU8 = AtomicU8::new(STRAT_ONE_FOR_ALL);
const STRAT_ONE_FOR_ALL: u8 = 0;
const STRAT_REST_FOR_ONE: u8 = 1;
/// Dependencies that must be live for a restart to be worthwhile (queried via
/// `host.is-up`); empty = no dependency gating.
static REQUIRES: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Actors to restart on each proactive `tick` (a scheduled / rolling restart);
/// empty = `tick` is a no-op.
static RESTART_ON_TICK: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// `[trigger, target, payload]`: when `trigger` fails, deliver `payload` to
/// `target` (`host.deliver`). Empty = disabled.
static DELIVER: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// `[trigger, template, name]`: when `trigger` fails, instantiate `name` from
/// `template` (`host.instantiate`). Empty = disabled.
static INSTANTIATE: Mutex<Vec<String>> = Mutex::new(Vec::new());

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
            } else if let Some(v) = part.strip_prefix("strategy=") {
                let s = match v.trim() {
                    "rest-for-one" => STRAT_REST_FOR_ONE,
                    _ => STRAT_ONE_FOR_ALL,
                };
                STRATEGY.store(s, Ordering::Relaxed);
            } else if let Some(v) = part.strip_prefix("restart-on-tick=") {
                *RESTART_ON_TICK.lock().unwrap() = parse_list(v);
            } else if let Some(v) = part.strip_prefix("deliver=") {
                *DELIVER.lock().unwrap() = parse_list(v);
            } else if let Some(v) = part.strip_prefix("instantiate=") {
                *INSTANTIATE.lock().unwrap() = parse_list(v);
            } else if let Some(v) = part.strip_prefix("tick=") {
                if let Ok(ms) = v.trim().parse::<u32>() {
                    // Request the proactive cadence; the host owns the timer.
                    ctl::set_timer(ms);
                }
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

        // #2g deliver: when the configured trigger fails, notify a target actor
        // with a fire-and-forget message (the control plane *informing* an actor).
        {
            let d = DELIVER.lock().unwrap();
            if d.len() == 3 && d[0] == exit.name {
                ctl::deliver(&d[1], "ctl", d[2].as_bytes());
            }
        }

        // #2g instantiate: when the configured trigger fails, spawn a new actor
        // from a template (the control plane *creating* an actor, e.g. a standby).
        {
            let n = INSTANTIATE.lock().unwrap();
            if n.len() == 3 && n[0] == exit.name {
                ctl::instantiate(&n[1], &n[2]);
            }
        }

        // #2b/#2d group fan-out: if the failed child is in a configured group,
        // drive the host to restart the appropriate siblings — every other
        // member (one-for-all) or only the members started after it
        // (rest-for-one). A deliberate sibling restart does not re-enter
        // on_child_exit, so there is no cascade storm.
        {
            let group = GROUP.lock().unwrap();
            if let Some(pos) = group.iter().position(|m| m == &exit.name) {
                let rest_for_one = STRATEGY.load(Ordering::Relaxed) == STRAT_REST_FOR_ONE;
                for (i, member) in group.iter().enumerate() {
                    // The failed member restarts via its own supervisor (the
                    // returned decision); rest-for-one skips predecessors.
                    if i == pos || (rest_for_one && i < pos) {
                        continue;
                    }
                    ctl::restart(member);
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

    fn tick() {
        // #2f proactive sweep: a scheduled restart of the configured actors,
        // driven by the host timer rather than any failure.
        for name in RESTART_ON_TICK.lock().unwrap().iter() {
            ctl::restart(name);
        }
    }
}

bindings::export!(Component with_types_in bindings);
