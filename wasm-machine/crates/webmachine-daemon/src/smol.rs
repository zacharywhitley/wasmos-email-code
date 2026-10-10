//! C.1 — Daemon-side smol dispatch glue.
//!
//! When a `StartRequest` arrives carrying
//! `TargetHint { kind: "smol", config }`, `MachineManager::start_machine`
//! routes through [`dispatch`] instead of spawning a local wasmtime
//! subprocess. Local-only StartRequests (no target, or
//! `target.kind != "smol"`) keep the existing path.
//!
//! The `v86-component::machine_model::DeploymentTarget` type lives in a
//! bin-only crate; this module reads its wire shape through
//! `webmachine_types::admission::TargetHint` (the subset of DeploymentTarget
//! fields a daemon needs to route). The config BTreeMap keys
//! (`reference`, `registry_base`, `api_base`, `arch`, `name`) match
//! `smol-target.md` decision D4.
//!
//! See `wasm-machine/docs/design/smol-target-followup.md` track C for
//! the plan; `wasm-machine/docs/design/smol-target.md` for the overall
//! arc.

use smol_realizer::{
    deploy, SmolArch, SmolDeploySpec, SmolError, SmolMachineHandle, SmolResources,
};
use webmachine_types::admission::TargetHint;
use webmachine_types::machine::MachineSpec;

/// Project a `(MachineSpec, TargetHint)` pair onto a `SmolDeploySpec`.
///
/// Panics only when the hint is malformed and `panic_on_bad_hint` is
/// true (test-only). In production, callers get an `Err` from a
/// subsequent `deploy()` if required fields are missing.
pub fn to_deploy_spec(spec: &MachineSpec, target: &TargetHint) -> SmolDeploySpec {
    let config = &target.config;
    let registry_ref = config
        .get("reference")
        .cloned()
        .unwrap_or_default();
    let registry_base = config.get("registry_base").cloned();
    let api_base = config.get("api_base").cloned();
    let arch = config.get("arch").and_then(|s| match s.as_str() {
        "amd64" => Some(SmolArch::Amd64),
        "arm64" => Some(SmolArch::Arm64),
        _ => None,
    });
    let name = config
        .get("name")
        .cloned()
        .or_else(|| Some(spec.name.clone()).filter(|s| !s.is_empty()));

    let cap = &spec.capability_profile;
    let memory_mb: Option<u32> = if cap.memory_bytes > 0 {
        Some((cap.memory_bytes / (1024 * 1024)).min(u32::MAX as u64) as u32)
    } else {
        None
    };
    let cpus: Option<u32> = if cap.cpus > 0 { Some(cap.cpus) } else { None };
    let resources = SmolResources {
        cpus,
        memory_mb,
        disk_gb: None,
    };

    SmolDeploySpec {
        pack_path: config.get("pack_path").map(std::path::PathBuf::from),
        registry_ref,
        registry_base,
        api_base,
        resources,
        env: Default::default(),
        arch,
        name,
    }
}

/// Dispatch a sealed `MachineSpec` + `TargetHint` to smolfleet.
///
/// Thin shim over [`smol_realizer::deploy`] that owns the
/// `(spec, target)` -> `SmolDeploySpec` projection.
pub async fn dispatch(
    spec: &MachineSpec,
    target: &TargetHint,
) -> Result<SmolMachineHandle, SmolError> {
    let deploy_spec = to_deploy_spec(spec, target);
    deploy(deploy_spec).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use webmachine_types::artifact::ArtifactRef;
    use webmachine_types::machine::CapabilityProfile;

    fn mk_spec(name: &str, mem_bytes: u64, cpus: u32) -> MachineSpec {
        MachineSpec {
            schema_version: "1.0".into(),
            name: name.into(),
            machine_id: String::new(),
            capability_profile: CapabilityProfile {
                trust_mode: "development".into(),
                filesystem: true,
                network: false,
                compute: true,
                repository: false,
                memory_bytes: mem_bytes,
                cpus,
            },
            kernel_ref: ArtifactRef {
                digest: "blake3:0".into(),
                size: 0,
                media_type: "application/x-bzimage".into(),
                sources: Vec::new(),
            },
            rootfs_ref: None,
            disk_refs: Vec::new(),
            snapshot_refs: Vec::new(),
            tool_refs: Vec::new(),
            restore_policy: None,
            vtpm_binding: None,
            network_attachments: Vec::new(),
            network_policy: None,
            policy_ref: None,
            deployment_hints: Vec::new(),
        }
    }

    #[test]
    fn to_deploy_spec_pulls_fields_from_target_hint() {
        let mut config = BTreeMap::new();
        config.insert("reference".into(), "library/go:latest".into());
        config.insert("registry_base".into(), "registry.example.com".into());
        config.insert("api_base".into(), "https://api.custom.smol".into());
        config.insert("arch".into(), "arm64".into());
        config.insert("name".into(), "override-name".into());
        let hint = TargetHint { kind: "smol".into(), config };

        let spec = mk_spec("spec-name", 512 * 1024 * 1024, 2);
        let out = to_deploy_spec(&spec, &hint);
        assert_eq!(out.registry_ref, "library/go:latest");
        assert_eq!(out.registry_base.as_deref(), Some("registry.example.com"));
        assert_eq!(out.api_base.as_deref(), Some("https://api.custom.smol"));
        assert!(matches!(out.arch, Some(SmolArch::Arm64)));
        assert_eq!(out.name.as_deref(), Some("override-name"));
    }

    #[test]
    fn to_deploy_spec_maps_resources_from_capability_profile() {
        let hint = TargetHint {
            kind: "smol".into(),
            config: BTreeMap::from([("reference".into(), "x/y:z".into())]),
        };
        let spec = mk_spec("rz-test", 256 * 1024 * 1024, 4);
        let out = to_deploy_spec(&spec, &hint);
        assert_eq!(out.resources.cpus, Some(4));
        assert_eq!(out.resources.memory_mb, Some(256));
    }

    #[test]
    fn to_deploy_spec_defaults_name_to_spec_name_when_hint_lacks_it() {
        let hint = TargetHint {
            kind: "smol".into(),
            config: BTreeMap::from([("reference".into(), "x/y:z".into())]),
        };
        let spec = mk_spec("fallback-name", 128 * 1024 * 1024, 1);
        let out = to_deploy_spec(&spec, &hint);
        assert_eq!(out.name.as_deref(), Some("fallback-name"));
    }

    #[test]
    fn to_deploy_spec_ignores_unknown_arch_strings() {
        let hint = TargetHint {
            kind: "smol".into(),
            config: BTreeMap::from([
                ("reference".into(), "x/y:z".into()),
                ("arch".into(), "s390x".into()),
            ]),
        };
        let spec = mk_spec("s", 0, 0);
        let out = to_deploy_spec(&spec, &hint);
        assert!(out.arch.is_none());
    }

    #[test]
    fn to_deploy_spec_omits_resources_when_capability_profile_is_zero() {
        let hint = TargetHint {
            kind: "smol".into(),
            config: BTreeMap::from([("reference".into(), "x/y:z".into())]),
        };
        let spec = mk_spec("z", 0, 0);
        let out = to_deploy_spec(&spec, &hint);
        assert_eq!(out.resources.cpus, None);
        assert_eq!(out.resources.memory_mb, None);
    }
}
