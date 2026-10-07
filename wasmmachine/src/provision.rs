//! Capability provisioning — Campaign II milestone 1 slice 5.
//!
//! The thinnest substrate contract the slice-5 test demands.
//!
//! A `CapabilityProvisioner` realizes a declared capability into
//! machine-owned durable state and independently observes whether
//! that capability is currently provisioned, independently of its
//! Running status. Deliberately NOT a package manager, dependency
//! resolver, or version pinner. Scope exactly matches what Slice 5
//! asked for; everything beyond that is a later-slice concern.
//!
//! Key invariants:
//!   1. Provisioning writes to the machine's durable storage
//!      (`<state>/machines/<name>/durable/capabilities/<id>/`).
//!   2. Observation reads durable state only — never the host
//!      user's PATH, never daemon-side bookkeeping, never a
//!      marker file that isn't backed by a real artifact. If
//!      the host's source artifact disappears after
//!      provisioning, the machine still observes Provisioned=Yes.
//!   3. `provision() → Ok` and `Provisioned=Yes` are not
//!      equivalent. The reconciler re-observes after provisioning
//!      to decide readiness.
//!   4. The trait sees `capability_id: "claude"` as a generic
//!      string; a Claude-specific *provider* is fine, but no
//!      Claude-specific lifecycle semantics.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::CapabilityDecl;

/// What a provisioner needs to know about the machine it is
/// provisioning for. Reads only; the provisioner writes to
/// `durable_dir` and returns.
pub struct MachineContext<'a> {
    pub machine_id: &'a str,
    pub machine_name: &'a str,
    pub durable_dir: &'a Path,
}

impl<'a> MachineContext<'a> {
    /// Convention: every capability lives at
    /// `<durable>/capabilities/<id>/`. The provisioner creates
    /// this directory and populates it with whatever constitutes
    /// the provisioned artifact.
    pub fn capability_dir(&self, capability_id: &str) -> PathBuf {
        self.durable_dir.join("capabilities").join(capability_id)
    }
}

#[derive(Debug, Clone)]
pub enum ProvisionOutcome {
    Installed { by: String, note: String },
    AlreadyPresent { by: String },
}

#[derive(Debug)]
pub enum ProvisionError {
    NoSourceArtifact(String),
    Io(std::io::Error),
    Other(String),
}

impl std::fmt::Display for ProvisionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSourceArtifact(s) => write!(f, "source artifact not found: {s}"),
            Self::Io(e) => write!(f, "io: {e}"),
            Self::Other(s) => write!(f, "other: {s}"),
        }
    }
}

impl std::error::Error for ProvisionError {}

impl From<std::io::Error> for ProvisionError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// Independent evidence of what the machine's durable state
/// says about a capability right now. NOT derived from the
/// result of a prior `provision` call — must be computable from
/// durable state alone.
#[derive(Debug, Clone)]
pub struct ProvisionObservation {
    pub provisioned: bool,
    /// A short description a reader can trust — usually the
    /// path to the artifact that proves provisioning. `None`
    /// when `provisioned` is `false`.
    pub evidence: Option<String>,
}

pub trait CapabilityProvisioner: Send + Sync {
    /// Short, kebab-cased identifier for the provisioner itself
    /// (not the capability). Shown in output as the `by` field
    /// when this provisioner realizes a need.
    fn name(&self) -> &'static str;

    /// Whether this provisioner can realize the given capability.
    /// A later slice may let several provisioners claim the
    /// same capability; slice 5 picks the first match.
    fn can_provision(&self, capability_id: &str) -> bool;

    /// Realize the capability into `ctx.durable_dir`. Must be
    /// idempotent: calling twice is harmless, and the second
    /// call returns `AlreadyPresent`.
    fn provision(
        &self,
        ctx: &MachineContext,
        capability_id: &str,
        decl: &CapabilityDecl,
    ) -> Result<ProvisionOutcome, ProvisionError>;

    /// Independently observe the capability's provisioned state
    /// by inspecting durable storage. Does NOT consult the host's
    /// PATH, user config, or any state outside `ctx.durable_dir`.
    fn observe(
        &self,
        ctx: &MachineContext,
        capability_id: &str,
        decl: &CapabilityDecl,
    ) -> ProvisionObservation;
}

/// Pick a provisioner for a capability id. Slice 5: first match.
pub fn pick_provisioner<'a>(
    registry: &'a [Box<dyn CapabilityProvisioner>],
    capability_id: &str,
) -> Option<&'a dyn CapabilityProvisioner> {
    registry
        .iter()
        .find(|p| p.can_provision(capability_id))
        .map(|b| b.as_ref())
}

/// Slice 5 registry. Hard-coded. Later slices turn this into a
/// configuration-driven loader.
pub fn default_registry() -> Vec<Box<dyn CapabilityProvisioner>> {
    vec![Box::new(ClaudeHostCopyProvisioner::new())]
}

// -----------------------------------------------------------------
// Claude provisioner — the slice 5 test capability.
// -----------------------------------------------------------------

/// Provisions `claude` by locating the host's `claude` binary via
/// $PATH and copying its bytes into the machine's durable
/// storage. The copy is a honest file (not a symlink): if the host
/// source disappears after provisioning, the machine's artifact
/// remains. Observation reads only the copied file; it never
/// consults the host.
///
/// Slice 5 scope: existence of the artifact is sufficient
/// evidence of provisioning. Executing the artifact belongs to
/// slice 6 (startup / running).
pub struct ClaudeHostCopyProvisioner;

impl ClaudeHostCopyProvisioner {
    pub fn new() -> Self {
        Self
    }

    fn artifact_path(ctx: &MachineContext, capability_id: &str) -> PathBuf {
        ctx.capability_dir(capability_id).join("bin").join("claude")
    }

    fn manifest_path(ctx: &MachineContext, capability_id: &str) -> PathBuf {
        ctx.capability_dir(capability_id).join("manifest.json")
    }

    fn find_host_claude() -> Option<PathBuf> {
        let path = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&path) {
            let c = dir.join("claude");
            // Resolve symlinks here (via metadata) so a broken
            // symlink does not look like a valid source.
            if let Ok(md) = std::fs::metadata(&c) {
                if md.is_file() {
                    return Some(c);
                }
            }
        }
        None
    }
}

impl Default for ClaudeHostCopyProvisioner {
    fn default() -> Self {
        Self::new()
    }
}

impl CapabilityProvisioner for ClaudeHostCopyProvisioner {
    fn name(&self) -> &'static str {
        "claude-host-copy"
    }

    fn can_provision(&self, capability_id: &str) -> bool {
        capability_id == "claude"
    }

    fn provision(
        &self,
        ctx: &MachineContext,
        capability_id: &str,
        decl: &CapabilityDecl,
    ) -> Result<ProvisionOutcome, ProvisionError> {
        // Idempotence: if observation already says Yes, return
        // without touching the host.
        if self.observe(ctx, capability_id, decl).provisioned {
            return Ok(ProvisionOutcome::AlreadyPresent {
                by: self.name().to_string(),
            });
        }

        let source = Self::find_host_claude().ok_or_else(|| {
            ProvisionError::NoSourceArtifact(
                "no `claude` on $PATH. slice-5 host-copy recipe cannot \
                 locate a source. install host claude or add a different \
                 provisioner."
                    .to_string(),
            )
        })?;

        let artifact = Self::artifact_path(ctx, capability_id);
        if let Some(parent) = artifact.parent() {
            fs::create_dir_all(parent)?;
        }

        // Copy bytes. `fs::copy` resolves symlinks and reads the
        // bytes at the end of the chain, so the machine ends up
        // with a real file independent of the host's symlink.
        let n = fs::copy(&source, &artifact)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&artifact)?.permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&artifact, perms)?;
        }

        let manifest = ArtifactManifest {
            capability_id: capability_id.to_string(),
            provisioner: self.name().to_string(),
            provisioned_at_unix: now_unix(),
            source_at_provision_time: source.display().to_string(),
            artifact_relpath: "bin/claude".to_string(),
            artifact_bytes: n,
        };
        let json = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| ProvisionError::Other(format!("encode manifest: {e}")))?;
        fs::write(Self::manifest_path(ctx, capability_id), &json)?;

        Ok(ProvisionOutcome::Installed {
            by: self.name().to_string(),
            note: format!(
                "copied {n} bytes from {} to {}",
                source.display(),
                artifact.display()
            ),
        })
    }

    fn observe(
        &self,
        ctx: &MachineContext,
        capability_id: &str,
        _decl: &CapabilityDecl,
    ) -> ProvisionObservation {
        let artifact = Self::artifact_path(ctx, capability_id);
        let provisioned = match fs::metadata(&artifact) {
            Ok(md) => md.is_file() && md.len() > 0,
            Err(_) => false,
        };
        ProvisionObservation {
            provisioned,
            evidence: if provisioned {
                Some(format!("artifact at {}", artifact.display()))
            } else {
                None
            },
        }
    }
}

#[derive(Serialize, Deserialize)]
struct ArtifactManifest {
    capability_id: String,
    provisioner: String,
    provisioned_at_unix: u64,
    source_at_provision_time: String,
    artifact_relpath: String,
    artifact_bytes: u64,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
