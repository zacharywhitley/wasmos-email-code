//! D4 (honest-limits): DigitalOcean Droplets API shapes.
//!
//! Matches the v2 Droplets API at <https://api.digitalocean.com/v2>
//! for the fields we actually set. All request bodies serialize
//! to JSON; responses deserialize from the single-object wrapper
//! DigitalOcean uses (`{"droplet": {...}}`).

use serde::{Deserialize, Serialize};

/// Request body for POST /v2/droplets.
#[derive(Debug, Clone, Serialize)]
pub struct CreateDropletRequest {
    pub name: String,
    pub region: String,
    pub size: String,
    pub image: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ssh_keys: Vec<String>,
    pub backups: bool,
    pub ipv6: bool,
    pub monitoring: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// cloud-init user_data; the build-agent reads
    /// WASMOS_LEASE_TOKEN from this.
    pub user_data: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vpc_uuid: Vec<String>,
}

/// Wrapper for responses: DO wraps single-droplet payloads as
/// `{"droplet": {...}}`.
#[derive(Debug, Clone, Deserialize)]
pub struct DropletEnvelope {
    pub droplet: Droplet,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Droplet {
    pub id: u64,
    pub name: String,
    pub status: String,
    #[serde(default)]
    pub networks: Networks,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct Networks {
    #[serde(default)]
    pub v4: Vec<NetworkV4>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NetworkV4 {
    pub ip_address: String,
    #[serde(rename = "type")]
    pub kind: String,
}

/// Build the create-droplet body. The capability token lands in
/// cloud-init user_data as `WASMOS_LEASE_TOKEN=<hex>` plus a
/// one-liner `systemctl start wasmos-build-agent`. The build-agent
/// in the C2 rust-builder image reads WASMOS_LEASE_TOKEN before
/// /proc/cmdline.
pub fn build_create_request(
    name: &str,
    region: &str,
    size: &str,
    image_slug: &str,
    capability_token_hex: &str,
) -> CreateDropletRequest {
    let user_data = format!(
        "#cloud-config\nruncmd:\n  - [ sh, -c, 'WASMOS_LEASE_TOKEN={} systemctl start wasmos-build-agent || true' ]\n",
        capability_token_hex,
    );
    CreateDropletRequest {
        name: name.into(),
        region: region.into(),
        size: size.into(),
        image: image_slug.into(),
        ssh_keys: Vec::new(),
        backups: false,
        ipv6: false,
        monitoring: false,
        tags: vec!["wasmos-managed".into()],
        user_data,
        vpc_uuid: Vec::new(),
    }
}

/// Picks the "public" v4 network address from a droplet response.
/// Returns None if the droplet has no public v4 (private-only).
pub fn public_v4(d: &Droplet) -> Option<&str> {
    d.networks
        .v4
        .iter()
        .find(|n| n.kind == "public")
        .map(|n| n.ip_address.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_body_carries_lease_token_in_user_data() {
        let req = build_create_request(
            "wasmos-abc12",
            "nyc3",
            "s-4vcpu-8gb",
            "wasmos-build-agent",
            "cafebabe1234",
        );
        let body = serde_json::to_value(&req).unwrap();
        assert_eq!(body["name"], "wasmos-abc12");
        assert_eq!(body["region"], "nyc3");
        assert_eq!(body["size"], "s-4vcpu-8gb");
        assert_eq!(body["image"], "wasmos-build-agent");
        let ud = body["user_data"].as_str().unwrap();
        assert!(
            ud.contains("WASMOS_LEASE_TOKEN=cafebabe1234"),
            "user_data must carry the token: {ud}"
        );
        assert!(
            body["tags"].as_array().unwrap().iter().any(|t| t == "wasmos-managed"),
            "every droplet is tagged wasmos-managed"
        );
    }

    #[test]
    fn create_body_omits_empty_arrays() {
        let req = build_create_request("n", "r", "s", "img", "tok");
        let body = serde_json::to_value(&req).unwrap();
        assert!(body.get("ssh_keys").is_none());
        assert!(body.get("vpc_uuid").is_none());
    }

    #[test]
    fn droplet_envelope_deserializes() {
        let json = r#"{"droplet":{"id":12345,"name":"wasmos-x","status":"active","networks":{"v4":[{"ip_address":"10.1.2.3","type":"private"},{"ip_address":"203.0.113.9","type":"public"}]}}}"#;
        let env: DropletEnvelope = serde_json::from_str(json).unwrap();
        assert_eq!(env.droplet.id, 12345);
        assert_eq!(env.droplet.status, "active");
        assert_eq!(public_v4(&env.droplet), Some("203.0.113.9"));
    }

    #[test]
    fn droplet_without_public_v4() {
        let json = r#"{"droplet":{"id":1,"name":"n","status":"new","networks":{"v4":[{"ip_address":"10.0.0.1","type":"private"}]}}}"#;
        let env: DropletEnvelope = serde_json::from_str(json).unwrap();
        assert_eq!(public_v4(&env.droplet), None);
    }

    #[test]
    fn droplet_minimal() {
        let json = r#"{"droplet":{"id":1,"name":"n","status":"new"}}"#;
        let env: DropletEnvelope = serde_json::from_str(json).unwrap();
        assert_eq!(env.droplet.id, 1);
        assert!(env.droplet.networks.v4.is_empty());
    }
}
