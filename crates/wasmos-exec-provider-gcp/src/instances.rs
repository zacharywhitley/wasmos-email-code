//! D2 (honest-limits): GCP Compute Engine instances API bodies.
//!
//! Shapes match the compute.googleapis.com REST API's v1
//! `instances.insert`, `instances.get`, and `zoneOperations.get`.
//! Only the fields we actually set + read are modeled.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Request body for POST /compute/v1/projects/{p}/zones/{z}/instances.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InsertInstanceRequest {
    pub name: String,
    pub machine_type: String,
    pub disks: Vec<AttachedDisk>,
    pub network_interfaces: Vec<NetworkInterface>,
    pub metadata: Metadata,
    /// `labels` show up in the GCP console; we tag every lease
    /// with `wasmos-managed:true` so an operator can find orphans
    /// easily.
    pub labels: HashMap<String, String>,
    pub scheduling: Scheduling,
}

#[derive(Debug, Clone, Serialize)]
pub struct AttachedDisk {
    pub boot: bool,
    #[serde(rename = "autoDelete")]
    pub auto_delete: bool,
    #[serde(rename = "initializeParams")]
    pub initialize_params: AttachedDiskInit,
}

#[derive(Debug, Clone, Serialize)]
pub struct AttachedDiskInit {
    #[serde(rename = "sourceImage")]
    pub source_image: String,
    #[serde(rename = "diskSizeGb")]
    pub disk_size_gb: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetworkInterface {
    pub network: String,
    #[serde(rename = "accessConfigs", skip_serializing_if = "Vec::is_empty")]
    pub access_configs: Vec<AccessConfig>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccessConfig {
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Metadata {
    pub items: Vec<MetadataItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MetadataItem {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Scheduling {
    /// We ALWAYS set this to automatic — a short-lived build
    /// worker should not persist across host maintenance events.
    #[serde(rename = "automaticRestart")]
    pub automatic_restart: bool,
}

/// Response for GET /compute/v1/projects/{p}/zones/{z}/instances/{name}.
#[derive(Debug, Clone, Deserialize)]
pub struct Instance {
    pub name: String,
    pub status: String,
    #[serde(default, rename = "networkInterfaces")]
    pub network_interfaces: Vec<InstanceNetworkInterface>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InstanceNetworkInterface {
    #[serde(default, rename = "networkIP")]
    pub network_ip: Option<String>,
}

/// Build the insert body. The capability token lands in instance
/// metadata as `wasmos-lease-token` — the build-agent on the
/// worker reads /computeMetadata/v1/instance/attributes/wasmos-lease-token.
pub fn build_insert_request(
    name: &str,
    machine_type: &str,
    source_image: &str,
    disk_size_gb: u32,
    capability_token_hex: &str,
) -> InsertInstanceRequest {
    let mut labels = HashMap::new();
    labels.insert("wasmos-managed".into(), "true".into());

    InsertInstanceRequest {
        name: name.into(),
        machine_type: machine_type.into(),
        disks: vec![AttachedDisk {
            boot: true,
            auto_delete: true,
            initialize_params: AttachedDiskInit {
                source_image: source_image.into(),
                disk_size_gb,
            },
        }],
        network_interfaces: vec![NetworkInterface {
            network: "global/networks/default".into(),
            // No ONE_TO_ONE_NAT — the agent is reached via IAP
            // TCP forwarding, not a public IP.
            access_configs: Vec::new(),
        }],
        metadata: Metadata {
            items: vec![MetadataItem {
                key: "wasmos-lease-token".into(),
                value: capability_token_hex.into(),
            }],
        },
        labels,
        scheduling: Scheduling {
            automatic_restart: false,
        },
    }
}

/// Build the fully-qualified machineType value Compute expects:
/// `zones/<zone>/machineTypes/<type>`.
pub fn machine_type_url(zone: &str, machine_type: &str) -> String {
    format!("zones/{zone}/machineTypes/{machine_type}")
}

/// Build a sourceImage value for a well-known project / family.
/// Example: `projects/debian-cloud/global/images/family/debian-12`.
pub fn source_image_url(project: &str, family: &str) -> String {
    format!("projects/{project}/global/images/family/{family}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_body_sets_wasmos_metadata() {
        let req = build_insert_request(
            "wasmos-abc123",
            &machine_type_url("us-central1-a", "n2-standard-8"),
            &source_image_url("my-project", "wasmos-build-agent"),
            50,
            "feedfeedfeed",
        );
        let body = serde_json::to_value(&req).unwrap();
        assert_eq!(body["name"], "wasmos-abc123");
        assert_eq!(body["labels"]["wasmos-managed"], "true");
        assert_eq!(body["disks"][0]["boot"], true);
        assert_eq!(body["disks"][0]["autoDelete"], true);
        assert_eq!(body["disks"][0]["initializeParams"]["diskSizeGb"], 50);
        let items = body["metadata"]["items"].as_array().unwrap();
        let token_item = items
            .iter()
            .find(|i| i["key"] == "wasmos-lease-token")
            .expect("wasmos-lease-token metadata item present");
        assert_eq!(token_item["value"], "feedfeedfeed");
        // No public NAT — the worker is private.
        let ni = &body["networkInterfaces"][0];
        assert_eq!(ni["network"], "global/networks/default");
        assert!(
            ni.get("accessConfigs").is_none()
                || ni["accessConfigs"].as_array().unwrap().is_empty()
        );
        assert_eq!(body["scheduling"]["automaticRestart"], false);
    }

    #[test]
    fn machine_type_url_shape() {
        assert_eq!(
            machine_type_url("us-east1-b", "n2-standard-8"),
            "zones/us-east1-b/machineTypes/n2-standard-8"
        );
    }

    #[test]
    fn source_image_url_shape() {
        assert_eq!(
            source_image_url("my-project", "wasmos-build-agent"),
            "projects/my-project/global/images/family/wasmos-build-agent"
        );
    }

    #[test]
    fn instance_response_deserializes() {
        let json = r#"{"name":"wasmos-abc","status":"RUNNING","networkInterfaces":[{"networkIP":"10.0.0.5"}]}"#;
        let inst: Instance = serde_json::from_str(json).unwrap();
        assert_eq!(inst.status, "RUNNING");
        assert_eq!(
            inst.network_interfaces[0].network_ip.as_deref(),
            Some("10.0.0.5"),
        );
    }

    #[test]
    fn instance_response_minimal() {
        let json = r#"{"name":"w","status":"PROVISIONING"}"#;
        let inst: Instance = serde_json::from_str(json).unwrap();
        assert_eq!(inst.status, "PROVISIONING");
        assert!(inst.network_interfaces.is_empty());
    }
}
