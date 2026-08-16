//! Library shell backing [`main.rs`]. Extracted so the admission-
//! gated instantiation path is exercisable from tests without
//! reaching for the sibling fortunecookie repo (fc-admission.wasm).
//!
//! Two pieces:
//!
//! 1. [`AdmissionGate`] — a narrow trait that models "run
//!    `admit_workload` for this embedder". `wasmos_runtime`'s
//!    [`AdmissionController`] implements it (that's the production
//!    wiring); tests supply their own inline mocks — no wasm needed.
//! 2. [`gate_and_instantiate`] — the pilot's one bit of new
//!    integration logic. Calls the gate, bails on refusal with a
//!    clean operator-facing error, and on grant proceeds to a real
//!    `wasmtime::Store::new(engine, HostState::new())` for the
//!    workload. The returned intersected caps come out with the
//!    store so callers can wire the linker to only the surfaces
//!    admission actually authorised.
//!
//! The demo binary in `main.rs` constructs a real
//! [`AdmissionController`] loading fc-admission.wasm and passes it
//! in as the gate. The unit tests in this file swap in a mock.

#![allow(deprecated)]

use anyhow::{anyhow, Result};
use wasmos_runtime::admission::{AdmissionController, AdmissionRefused, Capability};
use wasmos_runtime::internal::HostState;
use wasmtime::component::Linker;
use wasmtime::{Engine, Store};

/// Narrow abstraction over "admit this workload". Mirrors
/// [`AdmissionController::admit_workload`]'s signature verbatim so a
/// real controller drops in without adapters, and a test mock is a
/// two-line struct.
///
/// This trait exists ONLY so tests can substitute a fake gate — the
/// production path always uses [`AdmissionController`]. Do not grow
/// it into a general-purpose admission abstraction; the executor-
/// obligation intersection lives on [`AdmissionController`] and
/// that's where it belongs.
pub trait AdmissionGate {
    fn admit_workload(
        &self,
        digest: String,
        requested_caps: Vec<Capability>,
        outer_bound: &[Capability],
        metadata: Vec<(String, String)>,
    ) -> Result<Vec<Capability>, AdmissionRefused>;
}

impl AdmissionGate for AdmissionController {
    fn admit_workload(
        &self,
        digest: String,
        requested_caps: Vec<Capability>,
        outer_bound: &[Capability],
        metadata: Vec<(String, String)>,
    ) -> Result<Vec<Capability>, AdmissionRefused> {
        AdmissionController::admit_workload(self, digest, requested_caps, outer_bound, metadata)
    }
}

/// Outcome of a successful gate + instantiate cycle. The store is
/// the fresh `wasmtime::Store<HostState>` the embedder would drive
/// forward with the guest workload; the caps are what the executor
/// obligation intersection produced and what the caller SHOULD use
/// to decide which linker surfaces to wire.
pub struct Instantiated {
    pub store: Store<HostState>,
    pub granted_caps: Vec<Capability>,
}

/// Pilot integration point.
///
/// Runs admission through the supplied gate. On [`AdmissionRefused`]
/// converts the refusal into an [`anyhow::Error`] carrying the
/// digest + reason and returns EARLY — the workload store is not
/// constructed. On grant, constructs a fresh `wasmtime::Engine` and
/// `Store<HostState>` — the "workload `Store::new`" the ADR calls
/// out — and returns both alongside the intersected cap set.
///
/// A production embedder would then register linker caps keyed on
/// `granted_caps` and instantiate the guest component into the
/// store. Wiring linker caps by name is out of scope for this pilot;
/// the point is proving admission gates the Store::new call site.
pub fn gate_and_instantiate(
    gate: &dyn AdmissionGate,
    digest: String,
    requested_caps: Vec<Capability>,
    outer_bound: &[Capability],
    metadata: Vec<(String, String)>,
) -> Result<Instantiated> {
    let granted_caps = gate
        .admit_workload(digest.clone(), requested_caps, outer_bound, metadata)
        .map_err(|refused| {
            anyhow!(
                "admission refused for `{}`: {} — workload will NOT be instantiated",
                refused.digest,
                refused.reason,
            )
        })?;

    // The gate authorised the workload. Build the wasmtime pieces the
    // embedder would carry forward: an Engine (component-model on),
    // an empty component Linker parameterised on HostState, and the
    // Store the guest instance would attach to. Registering per-cap
    // linker surfaces (wasi_p2, wasmcm_host, ...) is the caller's
    // decision — this pilot proves the gate, not the linker wiring.
    let mut cfg = wasmtime::Config::new();
    cfg.wasm_component_model(true);
    let engine = Engine::new(&cfg)?;
    let _linker: Linker<HostState> = Linker::new(&engine);
    let store = Store::new(&engine, HostState::new());
    Ok(Instantiated { store, granted_caps })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two-mode inline mock: allow-and-return-all-caps, or deny.
    /// Sidesteps the sibling-repo dependency the fc-admission.wasm
    /// path carries.
    struct MockGate {
        outcome: Result<Vec<Capability>, AdmissionRefused>,
    }

    impl AdmissionGate for MockGate {
        fn admit_workload(
            &self,
            _digest: String,
            _requested_caps: Vec<Capability>,
            _outer_bound: &[Capability],
            _metadata: Vec<(String, String)>,
        ) -> Result<Vec<Capability>, AdmissionRefused> {
            self.outcome.clone()
        }
    }

    fn cap(name: &str) -> Capability {
        Capability {
            name: name.into(),
            scope: None,
        }
    }

    #[test]
    fn deny_prevents_workload_store_creation() {
        // The whole point of the pilot: a deny decision MUST short-
        // circuit before the workload Store::new call. This proves
        // gate_and_instantiate never even gets to build the store
        // when admission refuses.
        let gate = MockGate {
            outcome: Err(AdmissionRefused {
                digest: "sha256:baddigest".into(),
                reason: "policy digest not pinned".into(),
            }),
        };
        let result = gate_and_instantiate(
            &gate,
            "sha256:baddigest".into(),
            vec![cap("wasmos:storage/types@0.1.0")],
            &[cap("wasmos:storage/types@0.1.0")],
            vec![],
        );
        // `Result::expect_err` needs `T: Debug`; `Instantiated`
        // deliberately isn't Debug (it holds a `Store` which isn't),
        // so pattern-match instead.
        let err = match result {
            Ok(_) => panic!("deny MUST propagate as an error, got Ok"),
            Err(e) => e,
        };
        let msg = format!("{err}");
        assert!(
            msg.contains("sha256:baddigest") && msg.contains("policy digest not pinned"),
            "operator-facing error should carry digest + reason, got: {msg}",
        );
        assert!(
            msg.contains("will NOT be instantiated"),
            "error should be explicit that instantiation was skipped, got: {msg}",
        );
    }

    #[test]
    fn allow_proceeds_to_workload_store_and_returns_caps() {
        // Complements the deny test: when the gate allows, the pilot
        // MUST return the intersected caps AND a fresh Store<HostState>
        // — proving the caller has what it needs to move on to linker
        // registration + guest instantiation.
        let granted = vec![cap("wasmos:storage/types@0.1.0")];
        let gate = MockGate {
            outcome: Ok(granted.clone()),
        };
        let Instantiated {
            store,
            granted_caps,
        } = gate_and_instantiate(
            &gate,
            "sha256:goodigest".into(),
            granted.clone(),
            &granted,
            vec![("admission-time".into(), "1800000000".into())],
        )
        .expect("allow MUST produce a store");

        // Prove the store is real. `Engine::same` is the only public
        // way to check store identity without driving the store; here
        // we just prove `data()` is reachable, which requires a live
        // store.
        let _ = store.data();
        assert_eq!(
            granted_caps.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            vec!["wasmos:storage/types@0.1.0"],
        );
    }
}
