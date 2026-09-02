//! ADR-0029 Phase 6.5.e Session 1 (2026-09-02) — wasmos-native
//! install path for the `girder:host/ctl@0.1.0` interface the
//! control-actor imports.
//!
//! Mirror of the wit-bindgen `impl bind_control::girder::host::ctl::
//! Host for ControlHostState` block that used to live in the crate
//! root; retires the `bind_control::girder::host::ctl::add_to_linker`
//! call site in `ControlActorInstance::spawn` in favour of the
//! wasmos install path.
//!
//! # Scope discipline
//!
//! Retires the HOST side of the `control` bindgen (the
//! `girder:host/ctl` import interface). The GUEST side (`interface
//! control-lifecycle` exports: `init` / `on-child-exit` / `tick`)
//! stays on `wasmtime::component::bindgen!` for now — that's a
//! follow-up session (retire `bind_control::Control::
//! instantiate_async`, migrate to `wasmos_runtime_api::Runtime::
//! instantiate` + `Instance::call_export`).
//!
//! Matches the sqlink Phase 6.2.n Arc 1 cutover pattern (sqlink
//! commits `e1822ef0` → `f5824ffa`): shed the wit-bindgen host-
//! trait dispatch first, keep the guest side on wit-bindgen until
//! the export bridge is proven in a follow-up.
//!
//! # Shape
//!
//! `ControlCtlHost` captures a driver + timer-slot at construction
//! time. All six `girder:host/ctl` methods dispatch via
//! `#[host_iface(sync)]` — sync because the WIT contract's methods
//! are all non-blocking primitives (see
//! `wit-control/deps/host/host.wit`).
//!
//! # Timer-slot pattern
//!
//! `set-timer` mutates state observable from outside the handler
//! (`ControlActorInstance::requested_timer(&self)` reads it after
//! `spawn` returns). Under the wit-bindgen path this was a
//! `ControlHostState { requested_timer_ms: Option<u32> }` field on
//! the Store data, accessed via `store.data().requested_timer_ms`.
//! Under wasmos, the Store data is opaque to the handler layer, so
//! the timer slot moves to a shared `Arc<Mutex<Option<u32>>>` the
//! handler captures at register time and `ControlActorInstance`
//! reads directly.

use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, RuntimeError, RuntimeResult, SyncHostCall, WitEnum,
    WitRecord,
};
use wasmtime::component::{Component, Linker};

use crate::ControlDriver;

/// Wasmos-native handler for `girder:host/ctl@0.1.0`. Captures a
/// [`ControlDriver`] + timer slot at construction; all six methods
/// route to the driver, except `set-timer` which writes the slot
/// (read back by the runtime via
/// [`crate::ControlActorInstance::requested_timer`]).
pub struct ControlCtlHost {
    driver: Arc<dyn ControlDriver>,
    timer_slot: Arc<Mutex<Option<u32>>>,
}

impl ControlCtlHost {
    /// Construct with the driver + timer slot. Both `Arc`s are
    /// cheap to clone into the handler.
    pub fn new(driver: Arc<dyn ControlDriver>, timer_slot: Arc<Mutex<Option<u32>>>) -> Self {
        Self { driver, timer_slot }
    }
}

#[host_iface(sync)]
impl ControlCtlHost {
    /// `restart: func(name: string)` — cycle a named actor's
    /// incarnation. No-op if unknown.
    fn restart(
        &self,
        _ctx: &mut HostCallContext<'_>,
        name: String,
    ) -> RuntimeResult<()> {
        self.driver.restart(&name);
        Ok(())
    }

    /// `stop: func(name: string)` — terminal SupervisorKilled,
    /// never restarted. No-op if absent.
    fn stop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        name: String,
    ) -> RuntimeResult<()> {
        self.driver.stop(&name);
        Ok(())
    }

    /// `is-up: func(name: string) -> bool` — read-only presence
    /// check on the live topology.
    fn is_up(
        &self,
        _ctx: &mut HostCallContext<'_>,
        name: String,
    ) -> RuntimeResult<bool> {
        Ok(self.driver.is_up(&name))
    }

    /// `deliver: func(to: string, message-type: string, payload: list<u8>)` —
    /// fire-and-forget notification, silently dropped on absent
    /// actor or full mailbox.
    fn deliver(
        &self,
        _ctx: &mut HostCallContext<'_>,
        to: String,
        message_type: String,
        payload: Vec<u8>,
    ) -> RuntimeResult<()> {
        self.driver.deliver(&to, &message_type, payload);
        Ok(())
    }

    /// `instantiate: func(template: string, name: string)` — spawn
    /// a new actor from an operator-registered template. No-op if
    /// the template is unknown.
    fn instantiate(
        &self,
        _ctx: &mut HostCallContext<'_>,
        template: String,
        name: String,
    ) -> RuntimeResult<()> {
        self.driver.instantiate(&template, &name);
        Ok(())
    }

    /// `set-timer: func(interval-ms: u32)` — record the requested
    /// cadence into the shared slot; the runtime reads it after
    /// `spawn` returns. `0` clears any request.
    fn set_timer(
        &self,
        _ctx: &mut HostCallContext<'_>,
        interval_ms: u32,
    ) -> RuntimeResult<()> {
        let value = (interval_ms > 0).then_some(interval_ms);
        // Poisoned mutex would mean a prior handler panicked; the
        // control actor is trusted policy code so we surface the
        // panic through the wasmos error path rather than silently
        // continuing with stale state.
        let mut slot = self.timer_slot.lock().map_err(|_| {
            RuntimeError::msg(
                "ControlCtlHost::set_timer: timer_slot mutex poisoned — earlier handler panicked",
            )
        })?;
        *slot = value;
        Ok(())
    }
}

/// Install the `girder:host/ctl@0.1.0` interface on `linker`
/// against `component`, routing every method to `driver` +
/// updating `timer_slot` on `set-timer`.
///
/// No-op if the component doesn't import the interface (matches
/// [`wasmos_runtime_wasmtime_v48::sync_bridge::install_stateless_host_call`]
/// semantics).
///
/// Drop-in replacement for
/// `bind_control::girder::host::ctl::add_to_linker::<_,
/// HasSelf<ControlHostState>>(&mut linker, |s| s)?` in the
/// original wit-bindgen setup.
pub fn install_control_ctl_imports<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    driver: Arc<dyn ControlDriver>,
    timer_slot: Arc<Mutex<Option<u32>>>,
) -> RuntimeResult<()> {
    // `#[host_iface(sync)]` on `ControlCtlHost` generates
    // `impl SyncHostCall for ControlCtlHost` — no HostImports
    // composite needed as an intermediary; hand the handler
    // straight to the wasmos v48 sync bridge.
    let host: Arc<dyn SyncHostCall> =
        Arc::new(ControlCtlHost::new(driver, timer_slot));

    wasmos_runtime_wasmtime_v48::sync_bridge::install_stateless_host_call(
        engine,
        linker,
        component,
        "girder:host/ctl@0.1.0",
        host,
    )
}

// ── Session 4 (2026-09-02) — wasmos-native HostImports composite
// for the pure-wasmos actor instantiation path. Used by
// `ControlActorInstance::spawn` after the guest-side migration
// off the wit-bindgen `bind_control::Control::instantiate_async`
// path. `install_control_ctl_imports` above stays around for any
// caller that still owns a wasmtime `Linker<S>` (none today after
// Session 4's control-actor migration, but the sync_bridge wire is
// cheap to keep as an alternate install surface if a future
// consumer surfaces the need). ───────────────────────────────────

/// Build a wasmos [`HostImports`] composite carrying the
/// `girder:host/ctl@0.1.0` interface handler + timer slot. Sibling
/// of [`install_control_ctl_imports`] but produces a
/// [`HostImports`] instead of wiring into a `wasmtime::Linker`,
/// making it the right shape for the pure-wasmos actor
/// instantiation path (Session 4).
pub fn build_control_ctl_host_imports(
    driver: Arc<dyn ControlDriver>,
    timer_slot: Arc<Mutex<Option<u32>>>,
) -> HostImports {
    HostImports::new().register_sync(
        "girder:host/ctl@0.1.0",
        ControlCtlHost::new(driver, timer_slot),
    )
}

// ── Session 4 mirror types for the control-lifecycle GUEST
// exports. `bind_control` used to hand us these via bindgen; the
// wasmos-native path constructs / parses them through WitBridge. ─

/// Mirror of `bind_control::girder::control::types::FailureClass`
/// — WIT enum arm the control-actor branches on.
#[derive(Debug, Clone, Copy, WitEnum, PartialEq)]
pub enum WitFailureClass {
    Trap,
    ResourceExhausted,
    DeadlineExceeded,
    SupervisorKilled,
}

impl From<&girder_core::FailureClass> for WitFailureClass {
    fn from(f: &girder_core::FailureClass) -> Self {
        match f {
            girder_core::FailureClass::Trap(_) => Self::Trap,
            girder_core::FailureClass::ResourceExhausted(_) => Self::ResourceExhausted,
            girder_core::FailureClass::DeadlineExceeded => Self::DeadlineExceeded,
            girder_core::FailureClass::SupervisorKilled => Self::SupervisorKilled,
        }
    }
}

/// Mirror of `bind_control::girder::control::types::Decision` —
/// what the wasm control-actor returns from `on-child-exit`. Maps
/// 1:1 to [`crate::ControlDecision`] (the public API-shape) via
/// [`ControlDecision::from`].
#[derive(Debug, Clone, Copy, WitEnum, PartialEq)]
pub enum WitDecision {
    Restart,
    Escalate,
}

impl From<WitDecision> for crate::ControlDecision {
    fn from(d: WitDecision) -> Self {
        match d {
            WitDecision::Restart => Self::Restart,
            WitDecision::Escalate => Self::Escalate,
        }
    }
}

/// Mirror of `bind_control::girder::control::types::ChildExit` —
/// the record passed to `on-child-exit`. Constructed host-side and
/// lowered through WitBridge.
#[derive(Debug, Clone, WitRecord, PartialEq)]
pub struct ChildExit {
    pub name: String,
    pub failure: WitFailureClass,
    pub restarts: u32,
}

// ── Standalone handler unit tests ──────────────────────────────
//
// End-to-end parity is proven by the existing c12_* integration
// tests in girder-runtime — they exercise every one of the six
// ctl methods through a live control-actor that imports
// `girder:host/ctl` and drives it via one-for-all restart /
// is-up dependency query / stop-actor / deliver / instantiate /
// set-timer. These unit tests are a faster, isolated proof of
// the handler contract itself: each method dispatches to the
// driver, and `set-timer` writes the shared slot.

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use wasmos_runtime_api::{Bytes, HostCallCtxImpl, Value};

    /// Recording driver — captures each method's arguments so a
    /// test can assert the handler routed correctly.
    #[derive(Default)]
    struct RecordingDriver {
        restart_calls: Mutex<Vec<String>>,
        stop_calls: Mutex<Vec<String>>,
        is_up_calls: Mutex<Vec<String>>,
        deliver_calls: Mutex<Vec<(String, String, Vec<u8>)>>,
        instantiate_calls: Mutex<Vec<(String, String)>>,
        // Configurable is_up response.
        is_up_response: AtomicU32, // 0 = false, 1 = true
    }

    impl ControlDriver for RecordingDriver {
        fn restart(&self, name: &str) {
            self.restart_calls.lock().unwrap().push(name.to_string());
        }
        fn stop(&self, name: &str) {
            self.stop_calls.lock().unwrap().push(name.to_string());
        }
        fn is_up(&self, name: &str) -> bool {
            self.is_up_calls.lock().unwrap().push(name.to_string());
            self.is_up_response.load(Ordering::SeqCst) == 1
        }
        fn deliver(&self, to: &str, message_type: &str, payload: Vec<u8>) {
            self.deliver_calls
                .lock()
                .unwrap()
                .push((to.to_string(), message_type.to_string(), payload));
        }
        fn instantiate(&self, template: &str, name: &str) {
            self.instantiate_calls
                .lock()
                .unwrap()
                .push((template.to_string(), name.to_string()));
        }
    }

    /// Stub ctx that panics on any HostCallCtxImpl call — the
    /// ctl handler methods don't touch the ctx (no resource
    /// allocation, no per-call adapter services).
    struct StubCtx;
    impl HostCallCtxImpl for StubCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _res: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            unreachable!("ctl handler must not allocate host resources")
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            unreachable!("ctl handler must not recover resource reps")
        }
    }

    fn make(driver: Arc<RecordingDriver>) -> (ControlCtlHost, Arc<Mutex<Option<u32>>>) {
        let timer_slot = Arc::new(Mutex::new(None));
        let host = ControlCtlHost::new(driver, Arc::clone(&timer_slot));
        (host, timer_slot)
    }

    #[test]
    fn restart_routes_name_to_driver() {
        let driver = Arc::new(RecordingDriver::default());
        let (host, _) = make(Arc::clone(&driver));
        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        <ControlCtlHost as SyncHostCall>::call(
            &host,
            &mut ctx,
            "restart",
            vec![Value::String("actor-a".into())],
        )
        .expect("restart dispatch");
        assert_eq!(*driver.restart_calls.lock().unwrap(), vec!["actor-a"]);
    }

    #[test]
    fn stop_routes_name_to_driver() {
        let driver = Arc::new(RecordingDriver::default());
        let (host, _) = make(Arc::clone(&driver));
        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        <ControlCtlHost as SyncHostCall>::call(
            &host,
            &mut ctx,
            "stop",
            vec![Value::String("actor-b".into())],
        )
        .expect("stop dispatch");
        assert_eq!(*driver.stop_calls.lock().unwrap(), vec!["actor-b"]);
    }

    #[test]
    fn is_up_returns_bool_from_driver() {
        let driver = Arc::new(RecordingDriver::default());
        driver.is_up_response.store(1, Ordering::SeqCst);
        let (host, _) = make(Arc::clone(&driver));
        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        let out = <ControlCtlHost as SyncHostCall>::call(
            &host,
            &mut ctx,
            "is-up",
            vec![Value::String("actor-c".into())],
        )
        .expect("is-up dispatch");
        assert_eq!(out, vec![Value::Bool(true)]);
        assert_eq!(*driver.is_up_calls.lock().unwrap(), vec!["actor-c"]);
    }

    #[test]
    fn is_up_returns_false_when_driver_says_no() {
        let driver = Arc::new(RecordingDriver::default());
        driver.is_up_response.store(0, Ordering::SeqCst);
        let (host, _) = make(Arc::clone(&driver));
        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        let out = <ControlCtlHost as SyncHostCall>::call(
            &host,
            &mut ctx,
            "is-up",
            vec![Value::String("gone".into())],
        )
        .unwrap();
        assert_eq!(out, vec![Value::Bool(false)]);
    }

    #[test]
    fn deliver_routes_three_args() {
        let driver = Arc::new(RecordingDriver::default());
        let (host, _) = make(Arc::clone(&driver));
        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        <ControlCtlHost as SyncHostCall>::call(
            &host,
            &mut ctx,
            "deliver",
            vec![
                Value::String("dst".into()),
                Value::String("m-kind".into()),
                Value::Bytes(Bytes::from(vec![1u8, 2, 3])),
            ],
        )
        .expect("deliver dispatch");
        let calls = driver.deliver_calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "dst");
        assert_eq!(calls[0].1, "m-kind");
        assert_eq!(calls[0].2, vec![1u8, 2, 3]);
    }

    #[test]
    fn instantiate_routes_template_and_name() {
        let driver = Arc::new(RecordingDriver::default());
        let (host, _) = make(Arc::clone(&driver));
        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        <ControlCtlHost as SyncHostCall>::call(
            &host,
            &mut ctx,
            "instantiate",
            vec![
                Value::String("standby-tmpl".into()),
                Value::String("standby-1".into()),
            ],
        )
        .expect("instantiate dispatch");
        let calls = driver.instantiate_calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "standby-tmpl");
        assert_eq!(calls[0].1, "standby-1");
    }

    #[test]
    fn set_timer_writes_shared_slot_positive() {
        let driver = Arc::new(RecordingDriver::default());
        let (host, slot) = make(Arc::clone(&driver));
        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        <ControlCtlHost as SyncHostCall>::call(
            &host,
            &mut ctx,
            "set-timer",
            vec![Value::U32(500)],
        )
        .expect("set-timer dispatch");
        assert_eq!(*slot.lock().unwrap(), Some(500));
    }

    #[test]
    fn set_timer_zero_clears_slot() {
        let driver = Arc::new(RecordingDriver::default());
        let (host, slot) = make(Arc::clone(&driver));
        *slot.lock().unwrap() = Some(999);
        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        <ControlCtlHost as SyncHostCall>::call(
            &host,
            &mut ctx,
            "set-timer",
            vec![Value::U32(0)],
        )
        .expect("set-timer dispatch");
        assert_eq!(*slot.lock().unwrap(), None);
    }
}
