//! T2.0 — Tool install pipeline.
//!
//! Pipeline:
//!   manifest → validate → verify digest → admit capabilities
//!     → store artifact → project into PATH → emit proof
//!
//! Install-time policy is separate from runtime policy.
//! Installing curl does not imply unlimited network access.

use super::manifest::*;
use super::store::ToolStore;

// ================================================================
// Install policy
// ================================================================

/// Machine-level install policy.
#[derive(Debug, Clone)]
pub struct InstallPolicy {
    /// Capabilities the machine is willing to grant.
    pub allowed_capabilities: Vec<String>,
    /// Whether unsigned packages are accepted.
    pub allow_unsigned: bool,
    /// Maximum component size in bytes.
    pub max_component_bytes: usize,
}

impl InstallPolicy {
    /// Default policy: filesystem + stdout/stderr, no network/exec.
    pub fn default_policy() -> Self {
        Self {
            allowed_capabilities: vec![
                "filesystem.read".into(),
                "filesystem.write".into(),
                "stdout.write".into(),
                "stderr.write".into(),
            ],
            allow_unsigned: true, // for local development
            max_component_bytes: 50 * 1024 * 1024, // 50MB
        }
    }

    /// Permissive policy: all capabilities allowed.
    pub fn permissive() -> Self {
        Self {
            allowed_capabilities: vec![
                "filesystem.read".into(),
                "filesystem.write".into(),
                "network.fetch".into(),
                "command.exec".into(),
                "stdout.write".into(),
                "stderr.write".into(),
            ],
            allow_unsigned: true,
            max_component_bytes: 100 * 1024 * 1024,
        }
    }
}

// ================================================================
// Install result
// ================================================================

/// Result of a tool install operation.
#[derive(Debug, Clone)]
pub struct InstallResult {
    pub success: bool,
    pub tool_name: String,
    pub tool_version: String,
    pub digest: String,
    pub projected_paths: Vec<String>,
    pub granted_capabilities: Vec<String>,
    pub denied_capabilities: Vec<String>,
    pub proof: InstallProof,
    pub errors: Vec<String>,
}

/// Proof artifact for an install operation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InstallProof {
    pub operation: String,
    pub tool_name: String,
    pub tool_version: String,
    pub package_digest: String,
    pub component_digest: String,
    pub capabilities_requested: Vec<String>,
    pub capabilities_granted: Vec<String>,
    pub capabilities_denied: Vec<String>,
    pub projected_paths: Vec<String>,
    pub install_digest: String,
}

// ================================================================
// Install pipeline
// ================================================================

/// Execute the full install pipeline.
///
/// Steps:
///   1. Validate manifest
///   2. Verify artifact exists (simulated: component blob in store)
///   3. Admit capabilities against install policy
///   4. Store manifest
///   5. Project into PATH
///   6. Emit install proof
pub fn install_tool(
    store: &mut ToolStore,
    manifest: &ToolManifest,
    component_bytes: usize,
    policy: &InstallPolicy,
) -> InstallResult {
    let mut errors = Vec::new();

    // Step 1: Validate manifest
    let validation = manifest.validate();
    if !validation.valid {
        return InstallResult {
            success: false,
            tool_name: manifest.name.clone(),
            tool_version: manifest.version.clone(),
            digest: manifest.digest.clone(),
            projected_paths: Vec::new(),
            granted_capabilities: Vec::new(),
            denied_capabilities: Vec::new(),
            proof: empty_proof(&manifest.name),
            errors: validation.errors,
        };
    }

    // Step 2: Check component size
    if component_bytes > policy.max_component_bytes {
        errors.push(format!(
            "component size {} exceeds maximum {}",
            component_bytes, policy.max_component_bytes
        ));
        return InstallResult {
            success: false,
            tool_name: manifest.name.clone(),
            tool_version: manifest.version.clone(),
            digest: manifest.digest.clone(),
            projected_paths: Vec::new(),
            granted_capabilities: Vec::new(),
            denied_capabilities: Vec::new(),
            proof: empty_proof(&manifest.name),
            errors,
        };
    }

    // Step 3: Admit capabilities
    let requested = manifest.capabilities.requested();
    let mut granted = Vec::new();
    let mut denied = Vec::new();

    for cap in &requested {
        if policy.allowed_capabilities.contains(&cap.to_string()) {
            granted.push(cap.to_string());
        } else {
            denied.push(cap.to_string());
        }
    }

    // If any required capability is denied and required by grant policy, fail
    for req_grant in &manifest.policy.requires_grant {
        if denied.contains(req_grant) {
            errors.push(format!(
                "required capability '{}' denied by install policy",
                req_grant
            ));
        }
    }

    if !errors.is_empty() {
        return InstallResult {
            success: false,
            tool_name: manifest.name.clone(),
            tool_version: manifest.version.clone(),
            digest: manifest.digest.clone(),
            projected_paths: Vec::new(),
            granted_capabilities: granted.clone(),
            denied_capabilities: denied.clone(),
            proof: empty_proof(&manifest.name),
            errors,
        };
    }

    // Step 4: Store artifact
    store.put_blob(&manifest.entrypoint.component, component_bytes);
    store.put_manifest(manifest);
    store.mark_installed(&manifest.name, &manifest.digest);

    // Step 5: Project into PATH
    let mut projected_paths = vec![manifest.projection.path.clone()];
    store.add_path_entry(&manifest.projection.path, &manifest.name);

    // For bundles, project additional commands
    if manifest.kind == ToolKind::CliBundle {
        for cmd in &manifest.entrypoint.additional_commands {
            let path = format!("/bin/{}", cmd);
            store.add_path_entry(&path, &manifest.name);
            projected_paths.push(path);
        }
    }

    // Step 6: Emit proof
    let proof = InstallProof {
        operation: "install".into(),
        tool_name: manifest.name.clone(),
        tool_version: manifest.version.clone(),
        package_digest: manifest.digest.clone(),
        component_digest: manifest.entrypoint.component.clone(),
        capabilities_requested: requested.iter().map(|s| s.to_string()).collect(),
        capabilities_granted: granted.clone(),
        capabilities_denied: denied.clone(),
        projected_paths: projected_paths.clone(),
        install_digest: install_digest(manifest),
    };

    InstallResult {
        success: true,
        tool_name: manifest.name.clone(),
        tool_version: manifest.version.clone(),
        digest: manifest.digest.clone(),
        projected_paths,
        granted_capabilities: granted,
        denied_capabilities: denied,
        proof,
        errors: Vec::new(),
    }
}

fn empty_proof(tool_name: &str) -> InstallProof {
    InstallProof {
        operation: "install".into(),
        tool_name: tool_name.into(),
        tool_version: String::new(),
        package_digest: String::new(),
        component_digest: String::new(),
        capabilities_requested: Vec::new(),
        capabilities_granted: Vec::new(),
        capabilities_denied: Vec::new(),
        projected_paths: Vec::new(),
        install_digest: String::new(),
    }
}

fn install_digest(manifest: &ToolManifest) -> String {
    let content = format!("{}:{}:{}", manifest.name, manifest.version, manifest.digest);
    let mut h: u32 = 0x811c9dc5;
    for b in content.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    format!("{:08x}", h)
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_jq_succeeds() {
        let mut store = ToolStore::new();
        let manifest = jq_manifest();
        let policy = InstallPolicy::default_policy();
        let result = install_tool(&mut store, &manifest, 134_000, &policy);

        assert!(result.success);
        assert_eq!(result.tool_name, "jq");
        assert_eq!(result.tool_version, "1.7.1");
        assert!(result.projected_paths.contains(&"/bin/jq".to_string()));
        assert!(result.errors.is_empty());

        // Store state
        assert!(store.is_installed("jq"));
        assert!(store.resolve_command("jq").is_some());
    }

    #[test]
    fn install_coreutils_projects_all_commands() {
        let mut store = ToolStore::new();
        let manifest = coreutils_manifest();
        let policy = InstallPolicy::default_policy();
        let result = install_tool(&mut store, &manifest, 500_000, &policy);

        assert!(result.success);
        assert!(result.projected_paths.contains(&"/bin/coreutils".to_string()));
        assert!(result.projected_paths.contains(&"/bin/cat".to_string()));
        assert!(result.projected_paths.contains(&"/bin/wc".to_string()));

        // All commands resolve
        assert_eq!(store.resolve_command("cat").unwrap().name, "coreutils");
        assert_eq!(store.resolve_command("echo").unwrap().name, "coreutils");
    }

    #[test]
    fn install_emits_proof() {
        let mut store = ToolStore::new();
        let manifest = jq_manifest();
        let policy = InstallPolicy::default_policy();
        let result = install_tool(&mut store, &manifest, 134_000, &policy);

        assert_eq!(result.proof.operation, "install");
        assert_eq!(result.proof.tool_name, "jq");
        assert_eq!(result.proof.package_digest, manifest.digest);
        assert_eq!(result.proof.component_digest, manifest.entrypoint.component);
        assert!(!result.proof.install_digest.is_empty());
        assert!(result.proof.capabilities_granted.contains(&"filesystem.read".to_string()));
    }

    #[test]
    fn invalid_manifest_rejected() {
        let mut store = ToolStore::new();
        let mut manifest = jq_manifest();
        manifest.name = String::new();
        let policy = InstallPolicy::default_policy();
        let result = install_tool(&mut store, &manifest, 134_000, &policy);

        assert!(!result.success);
        assert!(!result.errors.is_empty());
        assert!(!store.is_installed("jq"));
    }

    #[test]
    fn oversized_component_rejected() {
        let mut store = ToolStore::new();
        let manifest = jq_manifest();
        let policy = InstallPolicy::default_policy();
        let result = install_tool(&mut store, &manifest, 100_000_000, &policy);

        assert!(!result.success);
        assert!(result.errors.iter().any(|e| e.contains("exceeds maximum")));
    }

    #[test]
    fn denied_capability_blocks_install() {
        let mut store = ToolStore::new();
        let mut manifest = jq_manifest();
        // Require network.fetch, which default policy denies
        manifest.capabilities.network_fetch = true;
        manifest.policy.requires_grant.push("network.fetch".into());
        let policy = InstallPolicy::default_policy();
        let result = install_tool(&mut store, &manifest, 134_000, &policy);

        assert!(!result.success);
        assert!(result.denied_capabilities.contains(&"network.fetch".to_string()));
    }

    #[test]
    fn permissive_policy_allows_network() {
        let mut store = ToolStore::new();
        let mut manifest = jq_manifest();
        manifest.capabilities.network_fetch = true;
        manifest.policy.requires_grant.push("network.fetch".into());
        let policy = InstallPolicy::permissive();
        let result = install_tool(&mut store, &manifest, 134_000, &policy);

        assert!(result.success);
        assert!(result.granted_capabilities.contains(&"network.fetch".to_string()));
    }

    #[test]
    fn install_digest_deterministic() {
        let manifest = jq_manifest();
        let d1 = install_digest(&manifest);
        let d2 = install_digest(&manifest);
        assert_eq!(d1, d2);
        assert!(!d1.is_empty());
    }

    #[test]
    fn proof_json_roundtrip() {
        let mut store = ToolStore::new();
        let manifest = jq_manifest();
        let policy = InstallPolicy::default_policy();
        let result = install_tool(&mut store, &manifest, 134_000, &policy);

        let json = serde_json::to_string_pretty(&result.proof).unwrap();
        let parsed: InstallProof = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.tool_name, "jq");
        assert_eq!(parsed.install_digest, result.proof.install_digest);
    }
}
