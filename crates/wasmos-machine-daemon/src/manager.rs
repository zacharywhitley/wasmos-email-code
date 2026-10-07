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
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::Mutex;

use crate::runtime::{MachineRuntime, Realization};
use crate::wire::{MachineState, RuntimeState};

pub struct Manager {
    pub state_root: PathBuf,
    pub runtime: Arc<dyn MachineRuntime>,
    pub live: Mutex<HashMap<String, Realization>>,
}

impl Manager {
    pub fn new(state_root: PathBuf, runtime: Arc<dyn MachineRuntime>) -> Self {
        Self {
            state_root,
            runtime,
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
            // Known-dead: tear it down and fall through to re-realize.
            existing.inner.teardown().await;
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

#[derive(Debug, thiserror::Error)]
pub enum RealizeFault {
    #[error("{0}")]
    Runtime(#[from] crate::runtime::RealizeError),
}
