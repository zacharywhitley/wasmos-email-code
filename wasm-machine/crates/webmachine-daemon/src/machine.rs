//! Machine lifecycle manager — start/stop/list machines via wasmtime subprocess.

use std::collections::HashMap;
use std::sync::Arc;
use tokio::process::Child;
use webmachine_types::admission::{self, AdmissionStatus, HostPolicy, StartRequest, StartResponse};
use webmachine_types::event::{EventKind, EventLog};
use webmachine_types::instance::{InstanceInfo, InstanceRecord, InstanceState};

use crate::cache::DaemonCache;
use crate::config::DaemonConfig;
use crate::runner::WasmtimeRunner;

/// A managed machine instance.
pub struct ManagedInstance {
    pub record: InstanceRecord,
    pub name: String,
    pub child: Option<Child>,
    pub started_at: std::time::Instant,
}

/// Manages the lifecycle of machine instances on this daemon.
pub struct MachineManager {
    instances: HashMap<String, ManagedInstance>,
    policy: HostPolicy,
    event_log: EventLog,
    runner: WasmtimeRunner,
    next_id: u32,
}

impl MachineManager {
    pub fn new(config: DaemonConfig, _cache: Arc<DaemonCache>) -> Self {
        Self {
            instances: HashMap::new(),
            policy: HostPolicy::local_dev(),
            event_log: EventLog::new(),
            runner: WasmtimeRunner::new(&config.daemon.component_path),
            next_id: 1,
        }
    }

    /// Start a machine from a StartRequest.
    pub async fn start_machine(&mut self, req: StartRequest) -> Result<StartResponse, String> {
        // Admission
        let outcome = admission::admit(&req, &self.policy, self.instances.len() as u32);
        if outcome.status != AdmissionStatus::Admitted {
            return Err(format!("admission denied: {}", outcome.reason));
        }

        let instance_id = format!("wm-{:04}", self.next_id);
        self.next_id += 1;
        let machine_id = outcome.machine_id.clone();

        self.event_log.emit(&instance_id, EventKind::RequestReceived, &req.spec.name);
        self.event_log.emit(&instance_id, EventKind::AdmissionCompleted, "admitted");

        // C.1 — if the StartRequest carries a smol target hint, route
        // through smol-realizer instead of spawning a local wasmtime
        // subprocess. See crates/webmachine-daemon/src/smol.rs.
        #[cfg(feature = "smol")]
        if let Some(target) = req.target.as_ref() {
            if target.kind == "smol" {
                let handle = crate::smol::dispatch(&req.spec, target)
                    .await
                    .map_err(|e| format!("smol dispatch: {e}"))?;
                let record = InstanceRecord {
                    instance_id: instance_id.clone(),
                    machine_id: machine_id.clone(),
                    state: InstanceState::Running,
                    exit_code: None,
                    error: String::new(),
                };
                self.instances.insert(instance_id.clone(), ManagedInstance {
                    record,
                    name: req.spec.name.clone(),
                    child: None,
                    started_at: std::time::Instant::now(),
                });
                self.event_log.emit(
                    &instance_id,
                    EventKind::Running,
                    &format!("smol dispatched: smolfleet id={}", handle.id),
                );
                return Ok(StartResponse {
                    instance_id,
                    machine_id,
                    status: AdmissionStatus::Admitted,
                });
            }
        }

        // Spawn wasmtime
        let name = req.spec.name.clone();
        let env_vars = self.build_env(&req);
        match self.runner.spawn(&env_vars).await {
            Ok(child) => {
                let record = InstanceRecord {
                    instance_id: instance_id.clone(),
                    machine_id: machine_id.clone(),
                    state: InstanceState::Running,
                    exit_code: None,
                    error: String::new(),
                };
                self.instances.insert(instance_id.clone(), ManagedInstance {
                    record,
                    name,
                    child: Some(child),
                    started_at: std::time::Instant::now(),
                });
                self.event_log.emit(&instance_id, EventKind::Running, "wasmtime spawned");

                Ok(StartResponse {
                    instance_id,
                    machine_id,
                    status: AdmissionStatus::Admitted,
                })
            }
            Err(e) => {
                self.event_log.emit(&instance_id, EventKind::Failed, &e);
                Err(e)
            }
        }
    }

    /// Stop a running machine.
    pub async fn stop_machine(&mut self, instance_id: &str) -> Result<(), String> {
        let inst = self.instances.get_mut(instance_id)
            .ok_or_else(|| format!("instance not found: {}", instance_id))?;

        if let Some(ref mut child) = inst.child {
            let _ = child.kill().await;
            inst.record.state = InstanceState::Stopped;
            self.event_log.emit(instance_id, EventKind::Stopped, "killed");
        }
        inst.child = None;
        Ok(())
    }

    /// List all instances.
    pub fn list(&self) -> Vec<InstanceInfo> {
        self.instances.values().map(|inst| {
            let uptime = if inst.record.state == InstanceState::Running {
                Some(inst.started_at.elapsed().as_secs())
            } else {
                None
            };
            InstanceInfo {
                instance_id: inst.record.instance_id.clone(),
                machine_id: inst.record.machine_id.clone(),
                state: inst.record.state,
                name: inst.name.clone(),
                uptime_secs: uptime,
            }
        }).collect()
    }

    /// Get a single instance's info.
    pub fn get(&self, instance_id: &str) -> Option<InstanceInfo> {
        self.list().into_iter().find(|i| i.instance_id == instance_id)
    }

    /// Get events for an instance.
    pub fn events(&self, instance_id: &str) -> Vec<&webmachine_types::event::MachineEvent> {
        self.event_log.events_for(instance_id)
    }

    fn build_env(&self, req: &StartRequest) -> Vec<(String, String)> {
        let mut env = vec![
            ("V86_MODE".into(), "linux".into()),
        ];
        if let Some(ref restore) = req.restore_from {
            env.push(("V86_RESTORE_SNAPSHOT".into(), restore.clone()));
        }
        env
    }
}
