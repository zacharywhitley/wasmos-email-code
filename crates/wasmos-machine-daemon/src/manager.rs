//! Daemon-local index of live realizations.
//!
//! This is the live-realization index, not an authoritative
//! machine registry. `machine.json` on disk owns Desired state.
//! This map answers one question only: "do I, this daemon
//! process right now, own a live realization for this URN?"
//!
//! Daemon crash semantics: index is memory-only, so a fresh
//! daemon starts empty. The reconciler sees `Absent` and
//! re-realizes. That is correct behavior for Slice 3; later
//! slices may add a tiny on-disk journal if daemon-restart
//! continuity becomes a requirement.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::sync::Mutex;

use crate::runtime::{
    pick_capability_runtime, CapabilityInstance, CapabilityRuntime, MachineRuntime,
    Realization, Session, SessionProvider,
};
use crate::wire::{
    CapabilityInstanceState, MachineState, RuntimeState, SessionState, TerminalRequest,
};

pub struct Manager {
    pub state_root: PathBuf,
    pub runtime: Arc<dyn MachineRuntime>,
    pub capability_runtimes: Vec<Box<dyn CapabilityRuntime>>,
    pub session_provider: Arc<dyn SessionProvider>,
    pub live: Mutex<HashMap<String, Realization>>,
}

impl Manager {
    pub fn new(
        state_root: PathBuf,
        runtime: Arc<dyn MachineRuntime>,
        capability_runtimes: Vec<Box<dyn CapabilityRuntime>>,
        session_provider: Arc<dyn SessionProvider>,
    ) -> Self {
        Self {
            state_root,
            runtime,
            capability_runtimes,
            session_provider,
            live: Mutex::new(HashMap::new()),
        }
    }

    /// Idempotent. If the URN already has a live realization,
    /// probe it and return the current state. Only realize if
    /// nothing is present.
    pub async fn realize(
        &self,
        machine_urn: &str,
        machine_durable_dir: Option<&std::path::Path>,
    ) -> Result<MachineState, RealizeFault> {
        let mut live = self.live.lock().await;

        if let Some(existing) = live.get_mut(machine_urn) {
            let state = existing.inner.probe().await;
            if matches!(state, RuntimeState::Running) {
                return Ok(machine_state_from(machine_urn, existing, state));
            }
            // Known-dead: tear down the entire ownership tree —
            // the realization AND every capability it owned —
            // then fall through to re-realize. This is where the
            // slice-6 "runtime replacement triggers restart"
            // semantics live: capability instances cannot outlive
            // the realization that spawned them.
            teardown_realization(existing).await;
            live.remove(machine_urn);
        }

        let state_dir = self.realization_state_dir(machine_urn);
        let realization = self
            .runtime
            .realize(machine_urn, &state_dir, machine_durable_dir)
            .await
            .map_err(RealizeFault::from)?;

        let out =
            machine_state_from(machine_urn, &realization, RuntimeState::Running);
        live.insert(machine_urn.to_string(), realization);
        Ok(out)
    }

    /// Start a capability inside an existing realization. The
    /// artifact path is machine-owned (slice 5). Idempotent: if
    /// the capability is already Running, returns the existing
    /// instance; if Dead, tears down and relaunches.
    pub async fn start_capability(
        &self,
        machine_urn: &str,
        capability_id: &str,
        artifact_path: &Path,
    ) -> Result<CapabilityInstanceState, CapabilityFault> {
        let mut live = self.live.lock().await;

        let realization = live.get_mut(machine_urn).ok_or_else(|| {
            CapabilityFault::MachineNotRealized(machine_urn.to_string())
        })?;

        // Check idempotence vs. known-dead.
        if let Some(existing) = realization.capabilities.get_mut(capability_id) {
            let state = existing.inner.probe().await;
            if matches!(state, RuntimeState::Running) {
                return Ok(capability_state_from(machine_urn, existing, state));
            }
            existing.inner.teardown().await;
            realization.capabilities.remove(capability_id);
        }

        let runtime = pick_capability_runtime(
            &self.capability_runtimes,
            capability_id,
        )
        .ok_or_else(|| CapabilityFault::NoRuntime(capability_id.to_string()))?;

        let durable_dir = realization
            .machine_durable_dir
            .clone()
            .ok_or_else(|| {
                CapabilityFault::MissingContext(
                    "realization has no machine_durable_dir — a capability \
                     needs machine-owned storage to boot into. slice 4 should \
                     have attached it."
                        .into(),
                )
            })?;

        let state_dir = realization.realization_state_dir.clone();

        let instance = runtime
            .start(
                machine_urn,
                capability_id,
                artifact_path,
                &durable_dir,
                &state_dir,
            )
            .await
            .map_err(CapabilityFault::from)?;

        let out = capability_state_from(machine_urn, &instance, RuntimeState::Running);
        realization
            .capabilities
            .insert(capability_id.to_string(), instance);
        Ok(out)
    }

    /// Observation. Probes the capability (not just the map).
    /// Returns `None` when the daemon has no record of this
    /// (machine_urn, capability_id) pair.
    pub async fn observe_capability(
        &self,
        machine_urn: &str,
        capability_id: &str,
    ) -> Option<CapabilityInstanceState> {
        let mut live = self.live.lock().await;
        let realization = live.get_mut(machine_urn)?;
        let cap = realization.capabilities.get_mut(capability_id)?;
        let state = cap.inner.probe().await;
        if matches!(state, RuntimeState::Dead) {
            cap.inner.teardown().await;
            let removed = realization.capabilities.remove(capability_id)?;
            return Some(capability_state_from(
                machine_urn,
                &removed,
                RuntimeState::Dead,
            ));
        }
        Some(capability_state_from(machine_urn, cap, state))
    }

    /// Observation. Probes the realization (not just the map).
    /// Returns `None` if this daemon has never heard of this URN.
    pub async fn observe(&self, machine_urn: &str) -> Option<MachineState> {
        let mut live = self.live.lock().await;
        let r = live.get_mut(machine_urn)?;
        let state = r.inner.probe().await;
        if matches!(state, RuntimeState::Dead) {
            r.inner.teardown().await;
            let removed = live.remove(machine_urn)?;
            return Some(machine_state_from(machine_urn, &removed, RuntimeState::Dead));
        }
        Some(machine_state_from(machine_urn, r, state))
    }

    fn realization_state_dir(&self, machine_urn: &str) -> PathBuf {
        // Keep the sentinel/log inside the daemon's own directory
        // tree, not inside the machine's wasmmachine state dir.
        // The daemon owns realization-side state; wasmmachine
        // owns Desired state. They do not share files.
        self.state_root
            .join("daemon-realizations")
            .join(urn_slug(machine_urn))
    }
}

fn machine_state_from(
    machine_urn: &str,
    r: &Realization,
    state: RuntimeState,
) -> MachineState {
    MachineState {
        machine_urn: machine_urn.to_string(),
        instance_id: r.instance_id.clone(),
        provider: r.provider.to_string(),
        state,
        pid: r.pid,
        machine_durable_dir: r
            .machine_durable_dir
            .as_ref()
            .map(|p| p.display().to_string()),
        notes: r.notes.clone(),
    }
}

fn urn_slug(urn: &str) -> String {
    urn.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

async fn teardown_realization(r: &mut Realization) {
    // Sessions first (shortest-lived), then capabilities,
    // finally the machine itself. Ownership tree ordering.
    for (_, mut s) in r.sessions.drain() {
        s.inner.teardown().await;
    }
    for (_, mut cap) in r.capabilities.drain() {
        cap.inner.teardown().await;
    }
    r.inner.teardown().await;
}

fn capability_state_from(
    machine_urn: &str,
    c: &CapabilityInstance,
    state: RuntimeState,
) -> CapabilityInstanceState {
    CapabilityInstanceState {
        machine_urn: machine_urn.to_string(),
        capability_id: c.capability_id.clone(),
        instance_id: c.instance_id.clone(),
        provider: c.provider.to_string(),
        state,
        pid: c.pid,
        notes: c.notes.clone(),
    }
}

fn session_state_from(
    machine_urn: &str,
    instance_id: &str,
    s: &Session,
    state: RuntimeState,
) -> SessionState {
    SessionState {
        machine_urn: machine_urn.to_string(),
        instance_id: instance_id.to_string(),
        session_id: s.session_id.clone(),
        provider: s.provider.to_string(),
        state,
        pid: s.pid,
        io_socket_path: s.io_socket_path.display().to_string(),
        notes: s.notes.clone(),
    }
}

impl Manager {
    /// Attach a new session to this machine's realization. The
    /// session is ephemeral — not a reconciled Desired state.
    /// Each attach produces a new session_id even if a previous
    /// session is still alive.
    pub async fn attach_session(
        &self,
        machine_urn: &str,
        machine_name: &str,
        terminal: Option<TerminalRequest>,
    ) -> Result<SessionState, SessionFault> {
        let mut live = self.live.lock().await;
        let realization = live
            .get_mut(machine_urn)
            .ok_or_else(|| SessionFault::MachineNotRealized(machine_urn.to_string()))?;

        let durable = realization
            .machine_durable_dir
            .clone()
            .ok_or_else(|| {
                SessionFault::MissingContext(
                    "realization has no durable dir attached".into(),
                )
            })?;
        let state_dir = realization.realization_state_dir.clone();
        let instance_id = realization.instance_id.clone();

        // Collect provisioned-capability bin dirs. The shell
        // discovers these via the slice-5 convention
        // `<durable>/capabilities/<id>/bin/` for every entry
        // under capabilities/. The shell session provider does
        // NOT discover artifacts; the manager assembles the list.
        let caps_dir = durable.join("capabilities");
        let mut bin_dirs: Vec<std::path::PathBuf> = Vec::new();
        if let Ok(mut rd) = tokio::fs::read_dir(&caps_dir).await {
            while let Ok(Some(entry)) = rd.next_entry().await {
                let bin = entry.path().join("bin");
                if tokio::fs::try_exists(&bin).await.unwrap_or(false) {
                    bin_dirs.push(bin);
                }
            }
        }

        let session = self
            .session_provider
            .attach(
                machine_urn,
                machine_name,
                &instance_id,
                &durable,
                &state_dir,
                &bin_dirs,
                terminal,
            )
            .await
            .map_err(SessionFault::from)?;

        let out = session_state_from(
            machine_urn,
            &instance_id,
            &session,
            RuntimeState::Running,
        );
        realization.sessions.insert(session.session_id.clone(), session);
        Ok(out)
    }

    /// Watchdog sweep. Probes every realization; tears down any
    /// whose machine process has died (which cascades to tear
    /// down its capabilities and sessions). Called periodically
    /// from a background task spawned by `run_daemon` so that
    /// client-visible session lifetimes are bound to machine
    /// lifetimes without needing an in-process containment
    /// mechanism (the macOS model-only path from slice 6).
    pub async fn watchdog_sweep(&self) {
        let mut live = self.live.lock().await;
        let dead_urns: Vec<String> = {
            let mut out = Vec::new();
            for (urn, r) in live.iter_mut() {
                let s = r.inner.probe().await;
                if matches!(s, RuntimeState::Dead) {
                    out.push(urn.clone());
                }
            }
            out
        };
        for urn in dead_urns {
            if let Some(mut r) = live.remove(&urn) {
                teardown_realization(&mut r).await;
            }
        }
    }

    pub async fn observe_session(
        &self,
        machine_urn: &str,
        session_id: &str,
    ) -> Option<SessionState> {
        let mut live = self.live.lock().await;
        let realization = live.get_mut(machine_urn)?;
        let instance_id = realization.instance_id.clone();
        let s = realization.sessions.get_mut(session_id)?;
        let state = s.inner.probe().await;
        if matches!(state, RuntimeState::Dead) {
            s.inner.teardown().await;
            let removed = realization.sessions.remove(session_id)?;
            return Some(session_state_from(
                machine_urn,
                &instance_id,
                &removed,
                RuntimeState::Dead,
            ));
        }
        Some(session_state_from(machine_urn, &instance_id, s, state))
    }

    /// Resize an existing PTY session. Returns true if the
    /// resize was applied; false if the session is not
    /// PTY-backed or doesn't exist.
    pub async fn resize_session(
        &self,
        machine_urn: &str,
        session_id: &str,
        cols: u16,
        rows: u16,
    ) -> bool {
        let mut live = self.live.lock().await;
        let Some(realization) = live.get_mut(machine_urn) else {
            return false;
        };
        let Some(s) = realization.sessions.get_mut(session_id) else {
            return false;
        };
        s.inner.resize(cols, rows).await
    }

    pub async fn detach_session(
        &self,
        machine_urn: &str,
        session_id: &str,
    ) -> Option<SessionState> {
        let mut live = self.live.lock().await;
        let realization = live.get_mut(machine_urn)?;
        let instance_id = realization.instance_id.clone();
        let mut s = realization.sessions.remove(session_id)?;
        s.inner.teardown().await;
        Some(session_state_from(
            machine_urn,
            &instance_id,
            &s,
            RuntimeState::Dead,
        ))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RealizeFault {
    #[error("{0}")]
    Runtime(#[from] crate::runtime::RealizeError),
}

#[derive(Debug, thiserror::Error)]
pub enum CapabilityFault {
    #[error("machine '{0}' is not realized — cannot start a capability")]
    MachineNotRealized(String),
    #[error("no capability runtime for '{0}'")]
    NoRuntime(String),
    #[error("{0}")]
    Runtime(#[from] crate::runtime::CapabilityRuntimeError),
    #[error("missing context: {0}")]
    MissingContext(String),
}

#[derive(Debug, thiserror::Error)]
pub enum SessionFault {
    #[error("machine '{0}' is not realized — cannot attach a session")]
    MachineNotRealized(String),
    #[error("{0}")]
    Provider(#[from] crate::runtime::SessionError),
    #[error("missing context: {0}")]
    MissingContext(String),
}
