//! Machine admission pipeline.

use crate::machine::MachineSpec;

/// Admission outcome.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AdmissionOutcome {
    pub status: AdmissionStatus,
    pub machine_id: String,
    pub instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AdmissionStatus {
    Admitted,
    Denied,
    Queued,
}

/// Host policy for admission decisions.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HostPolicy {
    pub max_instances: u32,
    pub max_memory_bytes: u64,
    pub max_cpus: u32,
    pub allow_network: bool,
    pub allow_compute: bool,
    pub trust_mode: String,
}

impl HostPolicy {
    pub fn local_dev() -> Self {
        Self {
            max_instances: 8,
            max_memory_bytes: 4 * 1024 * 1024 * 1024, // 4 GiB
            max_cpus: 4,
            allow_network: true,
            allow_compute: true,
            trust_mode: "trusted-local".into(),
        }
    }

    pub fn production() -> Self {
        Self {
            max_instances: 64,
            max_memory_bytes: 32 * 1024 * 1024 * 1024,
            max_cpus: 16,
            allow_network: true,
            allow_compute: true,
            trust_mode: "strict".into(),
        }
    }
}

/// Minimal wire shape for a deployment-target hint carried on a
/// StartRequest.
///
/// `v86-component::machine_model::DeploymentTarget` lives in a
/// bin-only crate; this hint is the subset external daemons need to
/// route a request: a kind string that round-trips the TargetKind
/// serde form (`"smol"`, `"fly"`, …) and a free-form config BTreeMap.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct TargetHint {
    pub kind: String,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub config: std::collections::BTreeMap<String, String>,
}

/// Start request for a machine.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StartRequest {
    pub spec: MachineSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_from: Option<String>,
    /// Optional target hint. `None` means local wasmtime (default).
    /// `Some(TargetHint { kind: "smol", config })` routes to the
    /// smol realizer in webmachine-daemon (feature `smol`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetHint>,
}

/// Start response.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StartResponse {
    pub instance_id: String,
    pub machine_id: String,
    pub status: AdmissionStatus,
}

/// Admit a start request against a host policy.
pub fn admit(
    request: &StartRequest,
    policy: &HostPolicy,
    current_instances: u32,
) -> AdmissionOutcome {
    let spec = &request.spec;
    let machine_id = spec.compute_id();

    if current_instances >= policy.max_instances {
        return AdmissionOutcome {
            status: AdmissionStatus::Denied,
            machine_id,
            instance_id: None,
            reason: format!("instance limit ({}) reached", policy.max_instances),
        };
    }

    if spec.capability_profile.memory_bytes > policy.max_memory_bytes {
        return AdmissionOutcome {
            status: AdmissionStatus::Denied,
            machine_id,
            instance_id: None,
            reason: format!(
                "memory {} exceeds limit {}",
                spec.capability_profile.memory_bytes,
                policy.max_memory_bytes,
            ),
        };
    }

    if spec.capability_profile.network && !policy.allow_network {
        return AdmissionOutcome {
            status: AdmissionStatus::Denied,
            machine_id,
            instance_id: None,
            reason: "network not allowed by policy".into(),
        };
    }

    AdmissionOutcome {
        status: AdmissionStatus::Admitted,
        machine_id,
        instance_id: None, // Assigned by the machine manager
        reason: String::new(),
    }
}
