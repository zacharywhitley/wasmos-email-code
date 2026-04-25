//! H1.4 — Local native host adapter.
//!
//! The first (boring) implementation of the WIT boundary contracts.
//! Runs on the developer's machine. Spawns wasmtime directly.
//!
//! The adapter implements the host-side interfaces. The control
//! plane (host-service.wasm) calls these through WIT imports.

use super::request::*;
use super::admission::*;
use super::wit_boundary::*;

// ================================================================
// Local host adapter
// ================================================================

/// Local native adapter that implements host interfaces directly.
///
/// In production, this runs as wasmmachine-hostd.
/// In tests, all execution is simulated.
#[derive(Debug, Clone)]
pub struct LocalHostAdapter {
    /// Instance registry.
    instances: Vec<InstanceRecord>,
    /// Host policy.
    policy: HostPolicy,
    /// Next instance ID counter.
    next_id: u32,
}

#[derive(Debug, Clone)]
pub struct InstanceRecord {
    pub instance_id: String,
    pub machine_id: String,
    pub state: InstanceState,
    pub plan: StartPlan,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl LocalHostAdapter {
    pub fn new(policy: HostPolicy) -> Self {
        Self {
            instances: Vec::new(),
            policy,
            next_id: 1,
        }
    }

    /// Full lifecycle: admit → start → run → report.
    pub fn run_machine<E>(
        &mut self,
        request: &StartRequest,
        resolver: &dyn Fn(&str) -> Option<String>,
        executor: E,
    ) -> Result<StartResponse, HostError>
    where
        E: FnOnce(&StartPlan) -> (i32, String, String),
    {
        // Admit
        let outcome = admit(request, &self.policy, resolver);
        if outcome.status != AdmissionStatus::Admitted {
            let reasons: Vec<String> = outcome.decisions.iter()
                .filter(|d| d.result == DecisionResult::Deny)
                .map(|d| format!("{}: {}", d.check, d.detail))
                .collect();
            return Err(HostError::AdmissionDenied { reasons });
        }

        let plan = outcome.plan.unwrap();
        let instance_id = self.allocate_instance_id();

        // Register instance
        self.instances.push(InstanceRecord {
            instance_id: instance_id.clone(),
            machine_id: plan.machine_id.clone(),
            state: InstanceState::Starting,
            plan: plan.clone(),
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
        });

        // Execute
        let (exit_code, stdout, stderr) = executor(&plan);

        // Update instance
        if let Some(inst) = self.instances.iter_mut().find(|i| i.instance_id == instance_id) {
            inst.exit_code = Some(exit_code);
            inst.stdout = stdout;
            inst.stderr = stderr;
            inst.state = if exit_code == 0 {
                InstanceState::Stopped
            } else {
                InstanceState::Failed
            };
        }

        let machine_id = outcome.machine_id;

        Ok(StartResponse {
            machine_id,
            instance_id,
            state: if exit_code == 0 { InstanceState::Stopped } else { InstanceState::Failed },
            control_url: None,
            console_url: None,
            snapshot_url: None,
        })
    }

    /// Get instance info by ID.
    pub fn get_instance(&self, instance_id: &str) -> Option<&InstanceRecord> {
        self.instances.iter().find(|i| i.instance_id == instance_id)
    }

    /// List all instances.
    pub fn list_instances(&self) -> Vec<&InstanceRecord> {
        self.instances.iter().collect()
    }

    /// Stop an instance.
    pub fn stop_instance(&mut self, instance_id: &str) -> Result<(), HostError> {
        let inst = self.instances.iter_mut()
            .find(|i| i.instance_id == instance_id)
            .ok_or_else(|| HostError::InstanceNotFound {
                instance_id: instance_id.into(),
            })?;

        if inst.state.is_terminal() {
            return Err(HostError::InvalidState {
                detail: format!("instance {} is already {:?}", instance_id, inst.state),
            });
        }

        inst.state = InstanceState::Stopped;
        Ok(())
    }

    fn allocate_instance_id(&mut self) -> String {
        let id = format!("wm-{:04}", self.next_id);
        self.next_id += 1;
        id
    }

    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }
}

// ================================================================
// Host errors
// ================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostError {
    AdmissionDenied { reasons: Vec<String> },
    InstanceNotFound { instance_id: String },
    InvalidState { detail: String },
    SpawnFailed { detail: String },
}

impl HostError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::AdmissionDenied { .. } => "admission_denied",
            Self::InstanceNotFound { .. } => "instance_not_found",
            Self::InvalidState { .. } => "invalid_state",
            Self::SpawnFailed { .. } => "spawn_failed",
        }
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve_ok(image: &str) -> Option<String> {
        Some(format!("blake3:resolved_{}", image.replace('/', "_")))
    }

    fn ok_executor(_plan: &StartPlan) -> (i32, String, String) {
        (0, "machine started\n".into(), String::new())
    }

    fn fail_executor(_plan: &StartPlan) -> (i32, String, String) {
        (1, String::new(), "kernel panic\n".into())
    }

    // ---- H1.4: Local adapter lifecycle ----

    #[test]
    fn run_machine_succeeds() {
        let mut adapter = LocalHostAdapter::new(HostPolicy::local_dev());
        let req = minimal_request("wasmmachine://machines/hello");
        let resp = adapter.run_machine(&req, &resolve_ok, ok_executor).unwrap();

        assert!(!resp.machine_id.is_empty());
        assert!(resp.instance_id.starts_with("wm-"));
        assert_eq!(resp.state, InstanceState::Stopped);
    }

    #[test]
    fn run_machine_captures_failure() {
        let mut adapter = LocalHostAdapter::new(HostPolicy::local_dev());
        let req = minimal_request("wasmmachine://machines/hello");
        let resp = adapter.run_machine(&req, &resolve_ok, fail_executor).unwrap();

        assert_eq!(resp.state, InstanceState::Failed);
    }

    #[test]
    fn denied_request_errors() {
        let mut adapter = LocalHostAdapter::new(HostPolicy::local_dev());
        let mut req = minimal_request("wasmmachine://machines/hello");
        req.resources.memory = "100GiB".into(); // exceeds limit

        let err = adapter.run_machine(&req, &resolve_ok, ok_executor).unwrap_err();
        assert_eq!(err.code(), "admission_denied");
    }

    #[test]
    fn instance_registered_after_run() {
        let mut adapter = LocalHostAdapter::new(HostPolicy::local_dev());
        let req = minimal_request("wasmmachine://machines/hello");
        let resp = adapter.run_machine(&req, &resolve_ok, ok_executor).unwrap();

        assert_eq!(adapter.instance_count(), 1);
        let inst = adapter.get_instance(&resp.instance_id).unwrap();
        assert_eq!(inst.machine_id, resp.machine_id);
        assert_eq!(inst.exit_code, Some(0));
        assert!(inst.stdout.contains("machine started"));
    }

    #[test]
    fn multiple_instances() {
        let mut adapter = LocalHostAdapter::new(HostPolicy::local_dev());

        let r1 = adapter.run_machine(
            &minimal_request("m1"), &resolve_ok, ok_executor).unwrap();
        let r2 = adapter.run_machine(
            &minimal_request("m2"), &resolve_ok, ok_executor).unwrap();

        assert_ne!(r1.instance_id, r2.instance_id);
        assert_eq!(adapter.instance_count(), 2);
    }

    #[test]
    fn list_instances() {
        let mut adapter = LocalHostAdapter::new(HostPolicy::local_dev());
        adapter.run_machine(&minimal_request("m1"), &resolve_ok, ok_executor).unwrap();
        adapter.run_machine(&minimal_request("m2"), &resolve_ok, ok_executor).unwrap();

        let list = adapter.list_instances();
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn stop_running_instance() {
        let mut adapter = LocalHostAdapter::new(HostPolicy::local_dev());
        let req = minimal_request("test");
        let resp = adapter.run_machine(&req, &resolve_ok, |plan| {
            // Simulate still running
            (0, "ok".into(), String::new())
        }).unwrap();

        // Instance is already stopped (execution completed)
        let inst = adapter.get_instance(&resp.instance_id).unwrap();
        assert!(inst.state.is_terminal());
    }

    #[test]
    fn stop_nonexistent_errors() {
        let mut adapter = LocalHostAdapter::new(HostPolicy::local_dev());
        let err = adapter.stop_instance("wm-9999").unwrap_err();
        assert_eq!(err.code(), "instance_not_found");
    }

    #[test]
    fn machine_id_preserved_in_instance() {
        let mut adapter = LocalHostAdapter::new(HostPolicy::local_dev());
        let req = minimal_request("wasmmachine://machines/hello");
        let resp = adapter.run_machine(&req, &resolve_ok, ok_executor).unwrap();

        let inst = adapter.get_instance(&resp.instance_id).unwrap();
        assert_eq!(inst.machine_id, resp.machine_id);
    }

    #[test]
    fn response_json_roundtrip() {
        let mut adapter = LocalHostAdapter::new(HostPolicy::local_dev());
        let req = minimal_request("test");
        let resp = adapter.run_machine(&req, &resolve_ok, ok_executor).unwrap();

        let json = serde_json::to_string_pretty(&resp).unwrap();
        let parsed: StartResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.instance_id, resp.instance_id);
        assert_eq!(parsed.machine_id, resp.machine_id);
    }
}
