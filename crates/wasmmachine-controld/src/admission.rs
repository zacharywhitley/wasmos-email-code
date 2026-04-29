//! Admission controller — decides what machines are allowed to run.

use wasmmachine_types::admission::{self, HostPolicy, StartRequest, AdmissionOutcome, AdmissionStatus};
use wasmmachine_types::execution::{ExecutionRequest, CellResourceLimits, RuntimeBackend, AdmittedArtifact};

/// Controls admission of machine execution requests.
pub struct AdmissionController {
    policy: HostPolicy,
    admitted_count: u32,
}

impl AdmissionController {
    pub fn new() -> Self {
        Self {
            policy: HostPolicy::local_dev(),
            admitted_count: 0,
        }
    }

    /// Admit a start request and produce a signed execution request.
    pub fn admit(&mut self, req: &StartRequest) -> Result<ExecutionRequest, String> {
        let outcome = admission::admit(req, &self.policy, self.admitted_count);
        if outcome.status != AdmissionStatus::Admitted {
            return Err(format!("denied: {}", outcome.reason));
        }

        self.admitted_count += 1;

        // Collect artifact refs from the spec
        let mut artifacts = Vec::new();
        artifacts.push(AdmittedArtifact {
            digest: req.spec.kernel_ref.digest.clone(),
            size: req.spec.kernel_ref.size,
            role: "kernel".into(),
        });
        if let Some(ref rootfs) = req.spec.rootfs_ref {
            artifacts.push(AdmittedArtifact {
                digest: rootfs.digest.clone(),
                size: rootfs.size,
                role: "rootfs".into(),
            });
        }

        Ok(ExecutionRequest {
            machine_id: outcome.machine_id,
            machine_spec_digest: req.spec.compute_id(),
            spec: req.spec.clone(),
            admitted_artifacts: artifacts,
            capabilities: wasmmachine_types::capability::CapabilityManifest::default(),
            runtime_backend: RuntimeBackend::Wasmtime,
            resource_limits: CellResourceLimits {
                memory_bytes: req.spec.capability_profile.memory_bytes,
                cpus: req.spec.capability_profile.cpus as f32,
                ..Default::default()
            },
            environment: Vec::new(),
            restore_from: req.restore_from.clone(),
            signature: String::new(), // TODO: sign with controld key
            signing_key: String::new(),
        })
    }
}
