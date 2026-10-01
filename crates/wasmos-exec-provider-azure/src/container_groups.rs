//! D5 (honest-limits): Azure Container Instances request shapes.
//!
//! Targets the ARM REST API at `management.azure.com` with the
//! `Microsoft.ContainerInstance/containerGroups` 2023-05-01
//! version. Only the fields we actually set + read are modeled.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize)]
pub struct CreateContainerGroup {
    pub location: String,
    pub properties: ContainerGroupProperties,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerGroupProperties {
    pub containers: Vec<Container>,
    pub os_type: String,
    pub restart_policy: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip_address: Option<IpAddress>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Container {
    pub name: String,
    pub properties: ContainerProperties,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerProperties {
    pub image: String,
    pub resources: Resources,
    pub environment_variables: Vec<EnvironmentVariable>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<ContainerPort>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Resources {
    pub requests: ResourceRequests,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceRequests {
    pub cpu: f32,
    pub memory_in_gb: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct EnvironmentVariable {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(rename = "secureValue", skip_serializing_if = "Option::is_none")]
    pub secure_value: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContainerPort {
    pub port: u16,
    pub protocol: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpAddress {
    pub ports: Vec<IpPort>,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct IpPort {
    pub port: u16,
    pub protocol: String,
}

/// Response shape for PUT + GET on the container-group resource.
/// We decode only what we need: provisioningState + the public
/// IP if one was assigned.
#[derive(Debug, Clone, Deserialize)]
pub struct ContainerGroup {
    pub name: String,
    pub properties: ContainerGroupResponseProperties,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerGroupResponseProperties {
    #[serde(default)]
    pub provisioning_state: Option<String>,
    #[serde(default)]
    pub ip_address: Option<IpAddressResponse>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpAddressResponse {
    pub ip: Option<String>,
    #[serde(default)]
    pub fqdn: Option<String>,
}

/// Build the create-container-group body. The lease token lands
/// as a `secureValue` environment variable so Azure keeps it out
/// of plain-text logs.
pub fn build_create_body(
    location: &str,
    image: &str,
    cpu: f32,
    memory_in_gb: f32,
    capability_token_hex: &str,
) -> CreateContainerGroup {
    CreateContainerGroup {
        location: location.into(),
        properties: ContainerGroupProperties {
            containers: vec![Container {
                name: "wasmos-build-agent".into(),
                properties: ContainerProperties {
                    image: image.into(),
                    resources: Resources {
                        requests: ResourceRequests {
                            cpu,
                            memory_in_gb,
                        },
                    },
                    environment_variables: vec![EnvironmentVariable {
                        name: "WASMOS_LEASE_TOKEN".into(),
                        value: None,
                        secure_value: Some(capability_token_hex.into()),
                    }],
                    command: Vec::new(),
                    ports: vec![ContainerPort {
                        port: 1024,
                        protocol: "TCP".into(),
                    }],
                },
            }],
            os_type: "Linux".into(),
            restart_policy: "Never".into(),
            ip_address: Some(IpAddress {
                ports: vec![IpPort {
                    port: 1024,
                    protocol: "TCP".into(),
                }],
                kind: "Public".into(),
            }),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_body_carries_token_as_secure_value() {
        let req = build_create_body(
            "eastus",
            "wasmos-build-agent:1.2.3",
            4.0,
            8.0,
            "babababa",
        );
        let body = serde_json::to_value(&req).unwrap();
        assert_eq!(body["location"], "eastus");
        assert_eq!(body["properties"]["osType"], "Linux");
        assert_eq!(body["properties"]["restartPolicy"], "Never");
        let container = &body["properties"]["containers"][0];
        assert_eq!(container["name"], "wasmos-build-agent");
        assert_eq!(container["properties"]["image"], "wasmos-build-agent:1.2.3");
        assert_eq!(container["properties"]["resources"]["requests"]["cpu"], 4.0);
        assert_eq!(container["properties"]["resources"]["requests"]["memoryInGb"], 8.0);
        let envs = container["properties"]["environmentVariables"].as_array().unwrap();
        let token_var = envs
            .iter()
            .find(|e| e["name"] == "WASMOS_LEASE_TOKEN")
            .expect("WASMOS_LEASE_TOKEN env var present");
        assert_eq!(token_var["secureValue"], "babababa");
        assert!(
            token_var.get("value").is_none(),
            "plain value must not be set for secret"
        );
        let ports = container["properties"]["ports"].as_array().unwrap();
        assert_eq!(ports[0]["port"], 1024);
        // Public IP addressing wire the build-agent port.
        assert_eq!(
            body["properties"]["ipAddress"]["type"],
            "Public"
        );
    }

    #[test]
    fn response_deserializes_running() {
        let json = r#"{
            "name": "wasmos-xyz",
            "properties": {
                "provisioningState": "Succeeded",
                "ipAddress": {"ip": "20.1.2.3", "fqdn": null}
            }
        }"#;
        let g: ContainerGroup = serde_json::from_str(json).unwrap();
        assert_eq!(g.name, "wasmos-xyz");
        assert_eq!(g.properties.provisioning_state.as_deref(), Some("Succeeded"));
        assert_eq!(
            g.properties.ip_address.unwrap().ip.as_deref(),
            Some("20.1.2.3"),
        );
    }

    #[test]
    fn response_deserializes_pending() {
        let json = r#"{"name":"n","properties":{"provisioningState":"Creating"}}"#;
        let g: ContainerGroup = serde_json::from_str(json).unwrap();
        assert_eq!(g.properties.provisioning_state.as_deref(), Some("Creating"));
        assert!(g.properties.ip_address.is_none());
    }
}
