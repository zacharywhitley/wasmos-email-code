//! D1 (honest-limits): Fly Machines API request/response shapes.
//!
//! These serialize to the JSON Fly's Machines API expects at
//! `https://api.machines.dev/v1/`. The shapes here match the
//! official Fly OpenAPI spec at
//! <https://docs.machines.dev/#tag/Machines/operation/Machines_create>
//! for the fields we actually set. Unused fields are omitted.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Request body for POST /v1/apps/{app}/machines.
#[derive(Debug, Clone, Serialize)]
pub struct CreateMachineRequest {
    pub name: String,
    pub config: MachineConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MachineConfig {
    pub image: String,
    pub guest: MachineGuest,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub env: HashMap<String, String>,
    /// If true, the machine is destroyed when the main process
    /// exits. We ALWAYS set this true — a lease is one-shot.
    pub auto_destroy: bool,
    /// By default Fly restarts failed machines; we set
    /// `restart.policy = "no"` so a crashed build-agent doesn't
    /// come back in a different state.
    pub restart: MachineRestart,
}

#[derive(Debug, Clone, Serialize)]
pub struct MachineGuest {
    pub cpu_kind: String,
    pub cpus: u32,
    pub memory_mb: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MachineRestart {
    pub policy: String,
}

/// Response body for POST /v1/apps/{app}/machines and
/// GET /v1/apps/{app}/machines/{id}.
#[derive(Debug, Clone, Deserialize)]
pub struct Machine {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub state: String,
    #[serde(default)]
    pub private_ip: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
}

/// Build the create-request body the provider uses on acquire.
/// The capability token lands as `WASMOS_LEASE_TOKEN` env var —
/// the build-agent reads it before `/proc/cmdline`.
pub fn build_create_request(
    name: &str,
    image: &str,
    cpu_count: u32,
    memory_mib: u64,
    region: &str,
    capability_token_hex: &str,
) -> CreateMachineRequest {
    let mut env = HashMap::new();
    env.insert("WASMOS_LEASE_TOKEN".to_string(), capability_token_hex.to_string());

    CreateMachineRequest {
        name: name.to_string(),
        region: if region.is_empty() {
            None
        } else {
            Some(region.to_string())
        },
        config: MachineConfig {
            image: image.to_string(),
            guest: MachineGuest {
                cpu_kind: "shared".into(),
                cpus: cpu_count,
                memory_mb: memory_mib,
            },
            env,
            auto_destroy: true,
            restart: MachineRestart {
                policy: "no".into(),
            },
        },
    }
}

/// Fly's `.vm.<app>.internal` DNS form reachable from inside the
/// Fly network. For a tunnel from outside, the operator sets up
/// `fly wireguard create` out of band and feeds the resulting
/// WireGuard config to the provider as a Tunnel impl.
pub fn internal_dns(app: &str, machine_id: &str) -> String {
    format!("{machine_id}.vm.{app}.internal")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_body_contains_lease_token_env() {
        let req = build_create_request(
            "worker-ab12",
            "registry.fly.io/wasmos-build-agent:1.2.3",
            8,
            16_384,
            "iad",
            "deadbeef0123",
        );
        let body = serde_json::to_value(&req).unwrap();
        assert_eq!(body["name"], "worker-ab12");
        assert_eq!(body["region"], "iad");
        assert_eq!(body["config"]["image"], "registry.fly.io/wasmos-build-agent:1.2.3");
        assert_eq!(body["config"]["guest"]["cpus"], 8);
        assert_eq!(body["config"]["guest"]["memory_mb"], 16_384);
        assert_eq!(body["config"]["guest"]["cpu_kind"], "shared");
        assert_eq!(body["config"]["auto_destroy"], true);
        assert_eq!(body["config"]["restart"]["policy"], "no");
        assert_eq!(
            body["config"]["env"]["WASMOS_LEASE_TOKEN"],
            "deadbeef0123",
        );
    }

    #[test]
    fn create_body_omits_region_when_empty() {
        let req = build_create_request("w", "img", 1, 256, "", "tok");
        let body = serde_json::to_value(&req).unwrap();
        assert!(body.get("region").is_none(), "empty region should be omitted");
    }

    #[test]
    fn internal_dns_shape() {
        assert_eq!(
            internal_dns("myapp", "e286064a123456"),
            "e286064a123456.vm.myapp.internal"
        );
    }

    #[test]
    fn machine_response_deserializes() {
        let json = r#"{"id":"abc","name":"w1","state":"started","private_ip":"fdaa::1","region":"iad"}"#;
        let m: Machine = serde_json::from_str(json).unwrap();
        assert_eq!(m.id, "abc");
        assert_eq!(m.state, "started");
        assert_eq!(m.private_ip.as_deref(), Some("fdaa::1"));
    }

    #[test]
    fn machine_response_deserializes_minimal() {
        let json = r#"{"id":"abc","state":"created"}"#;
        let m: Machine = serde_json::from_str(json).unwrap();
        assert_eq!(m.id, "abc");
        assert!(m.name.is_none());
        assert!(m.private_ip.is_none());
    }
}
