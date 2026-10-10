//! Realizer for `DeploymentTarget { kind: Smol }`.
//!
//! Composes a `.smolmachine` pack (built by the sibling `smol-pack`
//! crate) with the smol fleet control plane. The SDK integration (via
//! the published `smolmachines` crate, or a hand-rolled client if that
//! surface proves inadequate) lands in Slice 4 of the smol-target arc —
//! see `wasm-machine/docs/design/smol-target.md`.
//!
//! Slice 2 (this file) establishes the public API shape and a `deploy()`
//! stub that returns `SmolError::NotYetImplemented` so the webmachine-
//! controld glue in Slice 5 can be written against stable types while
//! Slices 3 and 4 land underneath.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Input for deploying a sealed MachineSpec onto a smol machine.
///
/// The caller (webmachine-controld) is expected to resolve a
/// `DeploymentTarget { kind: Smol, config }` into a `SmolDeploySpec`:
/// pull `reference` / `arch` / `api_base` from `config`, map
/// `ResourceRequirements` into `SmolResources`, and pass through env
/// and name.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmolDeploySpec {
    /// Local path to a `.smolmachine` file to push before creation. If
    /// `None`, the realizer assumes `registry_ref` already resolves on
    /// smolfleet (external push, catalog image, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_path: Option<PathBuf>,

    /// Registry reference: `namespace/name:tag` or
    /// `namespace/name@sha256:…`. Passed verbatim as
    /// `MachineSource.reference`.
    pub registry_ref: String,

    /// Optional registry base URL. Defaults to
    /// `registry.smolmachines.com` when unset. Used by Slice 3 for
    /// `smolvm pack push`; smolfleet itself is told only the reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_base: Option<String>,

    /// Optional override for the smolfleet API base URL. Defaults to
    /// `https://api.smolmachines.com` when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_base: Option<String>,

    /// Resource requirements.
    #[serde(default)]
    pub resources: SmolResources,

    /// Environment variables to inject into the machine.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,

    /// Optional arch selector for OCI-index registries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<SmolArch>,

    /// Optional display name for the machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Smol machine resource request.
///
/// `None` fields let smol apply its own defaults from the plan tier.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SmolResources {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpus: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_gb: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SmolArch {
    Amd64,
    Arm64,
}

impl SmolArch {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Amd64 => "amd64",
            Self::Arm64 => "arm64",
        }
    }
}

/// Handle to a created smol machine. Minimal in Slice 2; later slices
/// will attach exec / stop / snapshot methods.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmolMachineHandle {
    /// smolfleet-assigned machine id.
    pub id: String,
    /// Reported state at creation time (e.g. `"starting"` | `"running"`).
    pub state: String,
    /// The registry reference used to create the machine.
    pub registry_ref: String,
}

#[derive(Debug, thiserror::Error)]
pub enum SmolError {
    #[error("deploy() is not yet implemented — pending Slice 4 of the smol-target arc")]
    NotYetImplemented,
    #[error("pack file does not exist: {0}")]
    PackNotFound(PathBuf),
    #[error("smolmachines SDK error: {0}")]
    Sdk(String),
    #[error("smolvm CLI error: {0}")]
    PackPublish(String),
    #[error("invalid registry reference: {0}")]
    InvalidReference(String),
}

/// Deploy a sealed WasmMachine spec to smol.
///
/// With the `sdk` feature on, this body uses the published
/// `smolmachines` SDK (see `docs/design/smol-target.md` D1). Without
/// any backend feature, it validates inputs and returns
/// `NotYetImplemented` so Slice 5's controld glue can be written
/// against the stable types.
pub async fn deploy(spec: SmolDeploySpec) -> Result<SmolMachineHandle, SmolError> {
    validate_reference(&spec.registry_ref)?;
    if let Some(ref p) = spec.pack_path {
        if !p.exists() {
            return Err(SmolError::PackNotFound(p.clone()));
        }
    }

    #[cfg(feature = "sdk")]
    {
        return deploy_via_sdk(spec).await;
    }

    #[allow(unreachable_code)]
    Err(SmolError::NotYetImplemented)
}

#[cfg(feature = "sdk")]
async fn deploy_via_sdk(spec: SmolDeploySpec) -> Result<SmolMachineHandle, SmolError> {
    // If a local pack is supplied, push it to the registry first so
    // smolfleet can pull it on create. Credentials come from
    // `smolvm config registries edit` on the controld host.
    if let Some(ref pack) = spec.pack_path {
        smol_pack::push(pack, &spec.registry_ref, spec.registry_base.as_deref())
            .map_err(|e| SmolError::PackPublish(e.to_string()))?;
    }

    // smolmachines' SDK is sync; keep the controld's tokio runtime
    // unblocked by running the create call under `spawn_blocking`.
    let spec_moved = spec;

    let handle = tokio::task::spawn_blocking(move || -> Result<SmolMachineHandle, SmolError> {
        let mut connect = smolmachines::ConnectOptions::cloud();
        if let Some(ref base) = spec_moved.api_base {
            connect = connect.base_url(base.clone());
        }

        let builder = build_sdk_machine_builder(&spec_moved);
        let machine = builder
            .create_with(&connect)
            .map_err(|e| SmolError::Sdk(e.to_string()))?;

        Ok(SmolMachineHandle {
            id: machine.id().to_string(),
            state: format!("{:?}", machine.state()),
            registry_ref: spec_moved.registry_ref,
        })
    })
    .await
    .map_err(|e| SmolError::Sdk(format!("join error: {e}")))??;

    Ok(handle)
}

/// Construct the `smolmachines::MachineBuilder` our `deploy_via_sdk`
/// path hands to the SDK's `create_with`. Factored out so a unit test
/// can call `.build()` and assert on the resulting `MachineConfig`
/// without any network dispatch.
#[cfg(feature = "sdk")]
fn build_sdk_machine_builder(spec: &SmolDeploySpec) -> smolmachines::MachineBuilder {
    let name = spec
        .name
        .clone()
        .unwrap_or_else(|| default_name_from_ref(&spec.registry_ref));
    let mut builder = smolmachines::Machine::builder(name).image(&spec.registry_ref);
    if let Some(cpus) = spec.resources.cpus {
        builder = builder.cpus(u8::try_from(cpus).unwrap_or(u8::MAX));
    }
    if let Some(mem) = spec.resources.memory_mb {
        builder = builder.memory_mib(mem);
    }
    for (k, v) in &spec.env {
        builder = builder.env(k, v);
    }
    if let Some(a) = spec.arch {
        builder = builder.arch(a.name());
    }
    builder
}

#[cfg(feature = "sdk")]
fn default_name_from_ref(reference: &str) -> String {
    // "library/go:latest" -> "go"; "team/python-tools@sha256:…" -> "python-tools".
    let after_slash = reference.rsplit_once('/').map(|(_, r)| r).unwrap_or(reference);
    let before_sep = after_slash
        .split_once(|c: char| c == ':' || c == '@')
        .map(|(l, _)| l)
        .unwrap_or(after_slash);
    if before_sep.is_empty() {
        "wasm-machine".to_string()
    } else {
        before_sep.to_string()
    }
}

fn validate_reference(r: &str) -> Result<(), SmolError> {
    if r.is_empty() {
        return Err(SmolError::InvalidReference("empty reference".into()));
    }
    if !r.contains('/') {
        return Err(SmolError::InvalidReference(format!(
            "missing namespace: {r}"
        )));
    }
    if !r.contains(':') && !r.contains('@') {
        return Err(SmolError::InvalidReference(format!(
            "missing tag or digest: {r}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec_min(reference: &str) -> SmolDeploySpec {
        SmolDeploySpec {
            pack_path: None,
            registry_ref: reference.into(),
            registry_base: None,
            api_base: None,
            resources: SmolResources::default(),
            env: BTreeMap::new(),
            arch: None,
            name: None,
        }
    }

    #[test]
    fn arch_names() {
        assert_eq!(SmolArch::Amd64.name(), "amd64");
        assert_eq!(SmolArch::Arm64.name(), "arm64");
    }

    #[test]
    fn empty_reference_rejected() {
        assert!(matches!(
            validate_reference(""),
            Err(SmolError::InvalidReference(_))
        ));
    }

    #[test]
    fn reference_without_namespace_rejected() {
        assert!(matches!(
            validate_reference("python-tools:v1"),
            Err(SmolError::InvalidReference(_))
        ));
    }

    #[test]
    fn reference_without_tag_or_digest_rejected() {
        assert!(matches!(
            validate_reference("library/go"),
            Err(SmolError::InvalidReference(_))
        ));
    }

    #[test]
    fn tag_reference_accepted() {
        validate_reference("library/go:latest").unwrap();
        validate_reference("team/python-tools:v1").unwrap();
    }

    #[test]
    fn digest_reference_accepted() {
        validate_reference(
            "library/go@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        )
        .unwrap();
    }

    #[test]
    fn spec_roundtrips_as_json() {
        let mut spec = spec_min("library/go:latest");
        spec.env.insert("KEY".into(), "value".into());
        spec.resources.cpus = Some(2);
        spec.resources.memory_mb = Some(512);
        spec.arch = Some(SmolArch::Arm64);
        spec.name = Some("dev-sandbox".into());

        let j = serde_json::to_string(&spec).unwrap();
        let parsed: SmolDeploySpec = serde_json::from_str(&j).unwrap();
        assert_eq!(parsed.registry_ref, "library/go:latest");
        assert_eq!(parsed.env.get("KEY").unwrap(), "value");
        assert_eq!(parsed.resources.cpus, Some(2));
        assert_eq!(parsed.arch, Some(SmolArch::Arm64));
    }

    #[cfg(not(feature = "sdk"))]
    #[tokio::test]
    async fn deploy_returns_not_yet_implemented_without_backend() {
        let err = deploy(spec_min("library/go:latest")).await.unwrap_err();
        assert!(matches!(err, SmolError::NotYetImplemented));
    }

    #[cfg(feature = "sdk")]
    #[test]
    fn default_name_from_ref_strips_namespace_and_separator() {
        assert_eq!(default_name_from_ref("library/go:latest"), "go");
        assert_eq!(default_name_from_ref("team/python-tools:v1"), "python-tools");
        assert_eq!(
            default_name_from_ref("library/go@sha256:deadbeef"),
            "go"
        );
    }

    #[tokio::test]
    async fn deploy_rejects_missing_pack_file() {
        let mut spec = spec_min("library/go:latest");
        spec.pack_path = Some(PathBuf::from("/nonexistent/path/does-not-exist.smolmachine"));
        let err = deploy(spec).await.unwrap_err();
        assert!(matches!(err, SmolError::PackNotFound(_)));
    }

    #[tokio::test]
    async fn deploy_rejects_bad_reference() {
        let err = deploy(spec_min("not-a-reference")).await.unwrap_err();
        assert!(matches!(err, SmolError::InvalidReference(_)));
    }

    // V.3 — SDK mapping assertion. Proves build_sdk_machine_builder
    // threads SmolDeploySpec fields into the SDK's MachineConfig as
    // expected, without any network dispatch. Replaces a wiremock
    // end-to-end test; the HTTP serialization step itself belongs
    // to the smolmachines crate's own tests.
    #[cfg(feature = "sdk")]
    #[test]
    fn sdk_builder_threads_spec_fields_into_machine_config() {
        let mut spec = spec_min("library/go:latest");
        spec.name = Some("dev-sandbox".into());
        spec.resources.cpus = Some(2);
        spec.resources.memory_mb = Some(512);
        spec.env.insert("FOO".into(), "bar".into());
        spec.env.insert("API_KEY".into(), "x".into());
        spec.arch = Some(SmolArch::Arm64);

        let cfg = build_sdk_machine_builder(&spec).build();
        assert_eq!(cfg.image.as_deref(), Some("library/go:latest"));
        assert_eq!(cfg.resources.cpus, Some(2));
        assert_eq!(cfg.resources.memory_mib, Some(512));
        assert!(cfg.env.contains(&("FOO".into(), "bar".into())));
        assert!(cfg.env.contains(&("API_KEY".into(), "x".into())));
    }

    #[cfg(feature = "sdk")]
    #[test]
    fn sdk_builder_defaults_name_from_reference_when_unset() {
        let spec = spec_min("team/python-tools:v1");
        let cfg = build_sdk_machine_builder(&spec).build();
        // smolmachines surfaces the name on `.name` (verify through
        // Debug since the field is pub; adjust if upstream flips it
        // to a getter-only shape).
        let dbg = format!("{cfg:?}");
        assert!(dbg.contains("python-tools"), "name missing from {dbg}");
    }

    #[cfg(feature = "sdk")]
    #[test]
    fn sdk_builder_omits_resources_when_unset() {
        let spec = spec_min("library/go:latest");
        let cfg = build_sdk_machine_builder(&spec).build();
        assert_eq!(cfg.resources.cpus, None);
        assert_eq!(cfg.resources.memory_mib, None);
    }
}
