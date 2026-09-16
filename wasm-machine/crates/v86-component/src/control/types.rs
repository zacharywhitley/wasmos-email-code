//! Core data types for the Control Plane / Machine Assembly
//! Component.
//!
//! These types are the vocabulary the control plane exchanges with
//! callers (main.rs today; host-level orchestrators later) and with
//! the lower layers.  Phase 1 implements the data-type layer only;
//! resolver, validator, plan builder, and lifecycle manager land
//! in phases 2–5 (see [`super`] doc).
//!
//! ## §19 Q&A decisions locked in
//!
//! * **19.1 Specification format**: typed Rust structs are the
//!   canonical internal form.  WIT stays documentation-quality.
//!   A TOML/JSON loader is an optional Phase 2+ frontend.
//! * **19.2 Identity model**: user-specified `machine_id` takes
//!   precedence; runtime auto-assignment is the fallback.  Content-
//!   derived ids are deferred until manifest replay lands.
//! * **19.3 Plan caching**: none in v1.  Every launch rebuilds the
//!   plan from the spec.
//! * **19.4 Restart semantics**: policy-selectable on
//!   [`LifecyclePolicy`] — [`RestartSemantics::ReusePlan`] default,
//!   [`RestartSemantics::ReplayManifest`] for deterministic replay,
//!   [`RestartSemantics::ReresolveSpec`] for picking up external
//!   artifact changes.
//! * **19.5 Multi-machine**: API shape supports multi-machine
//!   (`HashMap<String, MachineRecord>` internal state, every
//!   method takes a `machine_id`); single-machine behaviour in v1.

use crate::boot::{
    ArtifactType, BootConfig, CapabilitySet, DeterminismMode, FallbackPolicy,
    TrustState,
};
use crate::profile::types::DeviceClass;
use crate::substrate::{BudgetKind, ResetPolicy};

// ----------------------------------------------------------------
// ControlState
// ----------------------------------------------------------------

/// Explicit lifecycle state of a machine as seen by the control
/// plane.  This is a **control-plane-visible** state separate from
/// (but derivable from) [`crate::substrate::LifecycleState`] — the
/// substrate tracks execution, the control plane tracks assembly +
/// execution + policy.
///
/// Transitions follow the canonical assembly flow from §6:
///
/// ```text
///   Specified → Resolved → Validated → Planned → Instantiated
///                                                       ↓
///                                                    Running ⇄ Paused
///                                                    ↓     ↓
///                                                 Halted  Faulted
///                                                    ↓
///                                              (Running after restart)
///                                    any non-terminal → Stopped
/// ```
///
/// `Stopped` is terminal.  `Faulted` is a terminal substrate-level
/// error; the control plane treats it as non-recoverable without a
/// new spec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ControlState {
    /// Specification received; no resolution yet.
    Specified,
    /// Profile / provider / artifacts resolved.
    Resolved,
    /// Cross-layer validation passed.
    Validated,
    /// Assembly plan built and stored.
    Planned,
    /// Substrate instance created and handoff loaded.
    Instantiated,
    /// Actively running guest code via substrate.
    Running,
    /// Paused by policy or explicit request.
    Paused,
    /// Guest halted (awaiting restart or stop).
    Halted,
    /// Substrate or guest fault — not resumable without re-spec.
    Faulted,
    /// Machine terminated.  Terminal.
    Stopped,
}

impl ControlState {
    /// Returns `true` if a transition from `self` to `next` is
    /// permitted.  See the struct-level diagram.
    pub fn can_transition_to(self, next: ControlState) -> bool {
        use ControlState::*;
        if self == Stopped {
            return false;
        }
        if next == Stopped {
            return true;
        }
        matches!(
            (self, next),
            (Specified, Resolved)
                | (Resolved, Validated)
                | (Validated, Planned)
                | (Planned, Instantiated)
                | (Instantiated, Running)
                | (Running, Paused)
                | (Paused, Running)
                | (Running, Halted)
                | (Running, Faulted)
                | (Halted, Running)
                | (Halted, Planned)
        )
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            ControlState::Specified => "specified",
            ControlState::Resolved => "resolved",
            ControlState::Validated => "validated",
            ControlState::Planned => "planned",
            ControlState::Instantiated => "instantiated",
            ControlState::Running => "running",
            ControlState::Paused => "paused",
            ControlState::Halted => "halted",
            ControlState::Faulted => "faulted",
            ControlState::Stopped => "stopped",
        }
    }
}

impl std::fmt::Display for ControlState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// Restart / lifecycle policy
// ----------------------------------------------------------------

/// How a machine should be restarted — the §19.4 lock-in.
///
/// * [`RestartSemantics::ReusePlan`] — reuse the existing assembly
///   plan and stored handoff.  Fast path; maps to the substrate's
///   [`ResetPolicy::ReapplyHandoff`].  Default.
/// * [`RestartSemantics::ReplayManifest`] — rebuild from the stored
///   [`MachineManifest`].  Deterministic for replay; inputs are
///   pinned to their recorded hashes.
/// * [`RestartSemantics::ReresolveSpec`] — re-run the full
///   resolution + validation pipeline from the original
///   [`MachineSpecification`].  Picks up changes to external
///   artifacts (iPXE script chain targets, disk image contents).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default,
    serde::Serialize, serde::Deserialize,
)]
pub enum RestartSemantics {
    #[default]
    ReusePlan,
    ReplayManifest,
    ReresolveSpec,
}

impl RestartSemantics {
    pub const fn as_str(self) -> &'static str {
        match self {
            RestartSemantics::ReusePlan => "reuse-plan",
            RestartSemantics::ReplayManifest => "replay-manifest",
            RestartSemantics::ReresolveSpec => "reresolve-spec",
        }
    }
}

/// Control-plane-level lifecycle policy.  See §4.4 and §13.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LifecyclePolicy {
    /// Whether the control plane should call `start` automatically
    /// after a successful `launch`.
    pub auto_start: bool,
    /// How restart should be handled (§19.4 lock-in).
    pub restart_semantics: RestartSemantics,
    /// Reset policy to hand down to the substrate.
    pub reset_policy: ResetPolicy,
    /// Phase 5: escalate non-fatal validator diagnostics to fatal.
    /// When `true`:
    ///   * optional-class-absent warnings become errors
    ///   * degraded-allowed notes become errors
    ///   * resolver warnings (pinned-without-hash, etc.) become errors
    /// The default (`false`) preserves the permissive behaviour from
    /// Phase 3, matching §10.2 ("the control plane decides whether
    /// valid-but-degraded is acceptable").
    pub strict_validation: bool,
}

impl Default for LifecyclePolicy {
    fn default() -> Self {
        Self {
            auto_start: true,
            restart_semantics: RestartSemantics::default(),
            reset_policy: ResetPolicy::default(),
            strict_validation: false,
        }
    }
}

// ----------------------------------------------------------------
// Specification sub-types
// ----------------------------------------------------------------

/// Declarative selection of a machine profile.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProfileSelection {
    /// Profile id (e.g. `"linux-direct-v1"`).
    pub profile_id: String,
    /// Optional exact-version pin.  When `Some`, resolution fails
    /// if the registry's version for `profile_id` doesn't match —
    /// this is the deterministic-replay handle called out in §15.
    pub version_pin: Option<u32>,
}

impl ProfileSelection {
    pub fn new(profile_id: impl Into<String>) -> Self {
        Self {
            profile_id: profile_id.into(),
            version_pin: None,
        }
    }

    pub fn pinned(profile_id: impl Into<String>, version: u32) -> Self {
        Self {
            profile_id: profile_id.into(),
            version_pin: Some(version),
        }
    }
}

/// Declarative selection of a boot provider.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BootSelection {
    /// Provider id (e.g. `"linux-direct-v1"`, `"seabios-v1"`).
    pub provider_id: String,
    /// Config passed through to the provider.
    pub config: BootConfig,
    /// Fallback policy for the top-level provider dispatch.
    pub fallback_policy: FallbackPolicy,
}

impl BootSelection {
    pub fn new(provider_id: impl Into<String>) -> Self {
        Self {
            provider_id: provider_id.into(),
            config: BootConfig::default(),
            fallback_policy: FallbackPolicy::default(),
        }
    }
}

/// Declarative device requirement.  The control plane's
/// owned-string equivalent of [`crate::profile::types::DeviceDecl`];
/// the resolver translates this into a `DeviceDecl` when calling
/// the profile validator.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DeviceSpec {
    /// Stable id used in diagnostics and manifest records.
    pub id: String,
    /// Implementation kind (e.g. `"ide-piix3"`).  Informational.
    pub impl_kind: String,
    /// Abstract classes this device satisfies.
    pub classes: Vec<DeviceClass>,
}

impl DeviceSpec {
    pub fn new(
        id: impl Into<String>,
        impl_kind: impl Into<String>,
        classes: Vec<DeviceClass>,
    ) -> Self {
        Self {
            id: id.into(),
            impl_kind: impl_kind.into(),
            classes,
        }
    }
}

/// Where the raw bytes of an artifact come from, at specification
/// time (i.e. before resolution fetches / reads them).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ArtifactSourceRef {
    /// Inline bytes supplied by the caller.
    Inline(Vec<u8>),
    /// Filesystem path — the resolver reads the file.
    Path(String),
    /// URL — the resolver fetches via `wasi:http/outgoing-handler`.
    Url(String),
}

impl ArtifactSourceRef {
    pub const fn kind_str(&self) -> &'static str {
        match self {
            ArtifactSourceRef::Inline(_) => "inline",
            ArtifactSourceRef::Path(_) => "path",
            ArtifactSourceRef::Url(_) => "url",
        }
    }
}

/// Unresolved artifact reference in a [`MachineSpecification`].
/// Turned into a [`ResolvedArtifact`] by the Phase 2 resolver.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ArtifactRef {
    /// Stable id the provider uses to look the artifact up
    /// (e.g. `"kernel"`, `"initrd"`, `"script"`).
    pub artifact_id: String,
    pub artifact_type: ArtifactType,
    pub source: ArtifactSourceRef,
    /// Expected content hash — `Some` when the spec pins the
    /// artifact for reproducibility.  The resolver verifies on load.
    pub expected_hash: Option<String>,
    /// Optional format hint passed through to the provider.
    pub format_hint: Option<String>,
}

/// Declarative capability policy.  Mirrors
/// [`crate::boot::CapabilitySet`] but reserved on the control
/// plane so future versions can add policy metadata without
/// changing the lower-layer contract.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct CapabilityPolicy {
    pub artifact_read: bool,
    pub storage_read: bool,
    pub storage_write: bool,
    pub network_read: bool,
    pub network_write: bool,
    pub persistent_vars: bool,
}

impl CapabilityPolicy {
    /// Convert to the [`CapabilitySet`] the boot manager expects.
    pub fn to_capability_set(self) -> CapabilitySet {
        CapabilitySet {
            artifact_read: self.artifact_read,
            storage_read: self.storage_read,
            storage_write: self.storage_write,
            network_read: self.network_read,
            network_write: self.network_write,
            persistent_vars: self.persistent_vars,
        }
    }
}

/// Persistence policy — what state survives a restart.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct PersistencePolicy {
    /// Whether disk-image writes persist across restarts.
    pub disk_images_writable: bool,
    /// Whether firmware variable stores persist across restarts.
    pub firmware_vars_persistent: bool,
}

/// Determinism policy.  Bundles the substrate + boot determinism
/// surface so the spec has one place to pin reproducibility.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
pub struct DeterminismPolicy {
    pub mode: DeterminismMode,
    /// Default budget handed to the substrate's `RunRequest` when
    /// the control plane drives execution — `None` means
    /// unbounded.
    pub default_budget_kind: Option<BudgetKind>,
    pub default_budget_value: Option<u64>,
}

impl Default for DeterminismPolicy {
    fn default() -> Self {
        Self {
            mode: DeterminismMode::BestEffort,
            default_budget_kind: None,
            default_budget_value: None,
        }
    }
}

// ----------------------------------------------------------------
// MachineSpecification
// ----------------------------------------------------------------

/// Canonical specification version the control plane currently
/// understands.  Bumped additively for backwards-compatible
/// schema changes; breaking changes require a new top-level type.
pub const SPEC_VERSION: u32 = 1;

/// Default guest memory — 64 MiB — applied by
/// [`MachineSpecification::new`] when callers don't set it
/// explicitly.  Matches v86-component/main.rs's `GUEST_MEMORY_SIZE`
/// so the control plane's defaults line up with the existing
/// runtime.
pub const DEFAULT_GUEST_MEMORY_BYTES: u64 = 64 * 1024 * 1024;

/// The declarative input to the control plane.  See §7.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MachineSpecification {
    /// Specification schema version.  Currently [`SPEC_VERSION`].
    pub spec_version: u32,
    /// Optional explicit machine id; the control plane auto-assigns
    /// when `None` (§19.2 lock-in).
    pub machine_id: Option<String>,
    pub profile: ProfileSelection,
    pub boot: BootSelection,
    /// Declared guest RAM in bytes.  The Phase 3 validator checks
    /// this against the profile descriptor's
    /// `resource_constraints.min_ram_bytes`.  Defaults to
    /// [`DEFAULT_GUEST_MEMORY_BYTES`] when built via
    /// [`MachineSpecification::new`].
    pub guest_memory_bytes: u64,
    pub devices: Vec<DeviceSpec>,
    pub artifacts: Vec<ArtifactRef>,
    pub capabilities: CapabilityPolicy,
    pub persistence: PersistencePolicy,
    pub determinism: DeterminismPolicy,
    pub lifecycle_policy: LifecyclePolicy,
}

impl MachineSpecification {
    /// Build a minimal specification with the required fields.
    /// All policy fields default to the conservative setting;
    /// `guest_memory_bytes` defaults to [`DEFAULT_GUEST_MEMORY_BYTES`].
    pub fn new(profile: ProfileSelection, boot: BootSelection) -> Self {
        Self {
            spec_version: SPEC_VERSION,
            machine_id: None,
            profile,
            boot,
            guest_memory_bytes: DEFAULT_GUEST_MEMORY_BYTES,
            devices: Vec::new(),
            artifacts: Vec::new(),
            capabilities: CapabilityPolicy::default(),
            persistence: PersistencePolicy::default(),
            determinism: DeterminismPolicy::default(),
            lifecycle_policy: LifecyclePolicy::default(),
        }
    }

    pub fn with_guest_memory_bytes(mut self, bytes: u64) -> Self {
        self.guest_memory_bytes = bytes;
        self
    }

    pub fn with_machine_id(mut self, id: impl Into<String>) -> Self {
        self.machine_id = Some(id.into());
        self
    }

    pub fn with_device(mut self, dev: DeviceSpec) -> Self {
        self.devices.push(dev);
        self
    }

    pub fn with_artifact(mut self, art: ArtifactRef) -> Self {
        self.artifacts.push(art);
        self
    }

    /// Look up an artifact by id.
    pub fn artifact(&self, id: &str) -> Option<&ArtifactRef> {
        self.artifacts.iter().find(|a| a.artifact_id == id)
    }

    /// Serialize this specification to pretty-printed JSON.  Used
    /// by tooling that wants to persist a spec for later replay.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Deserialize a specification from a JSON string.  The
    /// resolver will catch any schema-version mismatch via the
    /// normal Phase 2 [`super::resolver::validate_schema`] path.
    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

// ----------------------------------------------------------------
// AssemblyPlan
// ----------------------------------------------------------------

/// A resolved artifact — bytes loaded, hash computed, trust state
/// tagged.  Produced by the Phase 2 resolver from an [`ArtifactRef`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedArtifact {
    pub artifact_id: String,
    pub artifact_type: ArtifactType,
    /// Concrete bytes — the resolver has already read from Path /
    /// Url / Inline.
    pub bytes: Vec<u8>,
    /// Computed content hash.  Format is `"<algo>:<hex>"` —
    /// matches the convention used by the Pinned / Strict
    /// determinism modes in the boot layer.
    pub content_hash: Option<String>,
    pub format_hint: Option<String>,
    pub trust_state: TrustState,
    /// Where this artifact originated — preserved for the manifest.
    pub source_kind: &'static str,
}

impl ResolvedArtifact {
    pub fn size_bytes(&self) -> u64 {
        self.bytes.len() as u64
    }
}

/// Effective policy after defaults have been applied — recorded on
/// the plan + manifest for auditing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicySummary {
    pub auto_start: bool,
    pub restart_semantics: RestartSemantics,
    pub reset_policy: ResetPolicy,
    pub determinism_mode: DeterminismMode,
    pub effective_capabilities: CapabilitySet,
    pub persistence: PersistencePolicy,
}

/// Resolved operational form of a [`MachineSpecification`].
///
/// The Phase 2 resolver + Phase 3 planner produce this from a
/// successfully-validated specification.  It's the object the Phase
/// 4 lifecycle manager hands to the substrate's `instantiate`.
///
/// Many fields reference types from the lower layers so the plan is
/// a view over those contracts, not a re-definition:
///
///   * `resolved_profile` — `profile::MachineProfileDescriptor`
///   * `resolved_boot_request` — `boot::BootRequest`
///   * `resolved_devices` — `Vec<substrate::AttachedDevice>`
///   * `resource_map` — `substrate::ResourceMap`
///   * `substrate_request` — `substrate::MachineInstantiationRequest`
///
/// Phase 1 defines the struct but leaves the fields owned-typed;
/// Phase 3 will fill them by calling into the respective registries.
#[derive(Debug, Clone)]
pub struct AssemblyPlan {
    pub machine_id: String,
    pub resolved_profile: crate::profile::MachineProfileDescriptor,
    pub resolved_boot_request: crate::boot::BootRequest,
    pub resolved_devices: Vec<crate::substrate::AttachedDevice>,
    pub resolved_artifacts: Vec<ResolvedArtifact>,
    pub resource_map: crate::substrate::ResourceMap,
    pub substrate_request: crate::substrate::MachineInstantiationRequest,
    pub policy_summary: PolicySummary,
}

// ----------------------------------------------------------------
// MachineManifest
// ----------------------------------------------------------------

/// One entry in a manifest's artifact hash list.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ArtifactHashEntry {
    pub artifact_id: String,
    pub artifact_type: ArtifactType,
    pub size_bytes: u64,
    pub content_hash: Option<String>,
    pub trust_state: TrustState,
}

/// The stable, serializable record of what was actually assembled.
/// See §9.
///
/// Distinct from [`MachineSpecification`] because it carries
/// resolved / normalised values: exact profile version, exact
/// artifact hashes, effective capability set, and any degraded-mode
/// warnings.  Suitable for diagnostics, reproducibility, and
/// eventual signing / attestation workflows.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MachineManifest {
    pub machine_id: String,
    pub spec_version: u32,
    pub resolved_profile_id: String,
    pub resolved_profile_version: u32,
    pub resolved_provider_id: String,
    pub artifact_hashes: Vec<ArtifactHashEntry>,
    pub attached_devices: Vec<crate::substrate::AttachedDevice>,
    pub effective_capabilities: CapabilitySet,
    pub persistence_summary: PersistencePolicy,
    pub determinism_summary: DeterminismMode,
    /// Free-form warnings captured during resolution / validation —
    /// e.g. `"optional device 'fb' missing, continuing without
    /// display"`.
    pub warnings: Vec<String>,
    /// Sequence number assigned by the control plane's manifest
    /// recorder; bumped on every successful assembly of this
    /// machine id.  Allows replay tooling to distinguish
    /// manifests for the same id across time.
    pub logical_version: u64,
}

impl MachineManifest {
    /// Serialize this manifest to pretty-printed JSON.  Suitable
    /// for audit logs, reproducibility records, and future
    /// signing / attestation workflows (§17.3).
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Deserialize a manifest from a JSON string.
    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

// ----------------------------------------------------------------
// MachineStatus
// ----------------------------------------------------------------

/// Public status snapshot of one managed machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineStatus {
    pub machine_id: String,
    /// Control-plane-visible state.
    pub control_state: ControlState,
    /// Raw substrate state for machines that have been instantiated.
    /// `None` for machines still in pre-launch states
    /// (`Specified`..`Planned`).
    pub substrate_state: Option<crate::substrate::LifecycleState>,
    /// Name of the last operation the control plane executed
    /// (`"resolve"`, `"validate"`, `"plan"`, `"launch"`, ...).
    pub last_operation: Option<String>,
    /// Short human-readable description of the most recent fault,
    /// if any.
    pub fault_summary: Option<String>,
    /// Opaque reference to the manifest (e.g. `"logical_version=3"`)
    /// once one has been recorded.
    pub manifest_ref: Option<String>,
    /// Free-form diagnostic notes collected from the lower layers.
    pub diagnostics: Vec<String>,
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // ---- ControlState ----

    #[test]
    fn control_state_allowed_transitions() {
        use ControlState::*;
        assert!(Specified.can_transition_to(Resolved));
        assert!(Resolved.can_transition_to(Validated));
        assert!(Validated.can_transition_to(Planned));
        assert!(Planned.can_transition_to(Instantiated));
        assert!(Instantiated.can_transition_to(Running));
        assert!(Running.can_transition_to(Paused));
        assert!(Paused.can_transition_to(Running));
        assert!(Running.can_transition_to(Halted));
        assert!(Running.can_transition_to(Faulted));
        assert!(Halted.can_transition_to(Running));
        assert!(Halted.can_transition_to(Planned));
    }

    #[test]
    fn control_state_any_non_terminal_to_stopped() {
        use ControlState::*;
        for state in [
            Specified,
            Resolved,
            Validated,
            Planned,
            Instantiated,
            Running,
            Paused,
            Halted,
            Faulted,
        ] {
            assert!(
                state.can_transition_to(Stopped),
                "{state} should transition to Stopped",
            );
        }
    }

    #[test]
    fn control_state_stopped_is_terminal() {
        use ControlState::*;
        for target in [
            Specified, Resolved, Validated, Planned, Instantiated, Running, Paused,
            Halted, Faulted, Stopped,
        ] {
            assert!(!Stopped.can_transition_to(target));
        }
    }

    #[test]
    fn control_state_forbidden_transitions() {
        use ControlState::*;
        assert!(!Specified.can_transition_to(Running));
        assert!(!Validated.can_transition_to(Running));
        assert!(!Instantiated.can_transition_to(Paused));
        assert!(!Faulted.can_transition_to(Running));
        assert!(!Running.can_transition_to(Specified));
    }

    #[test]
    fn control_state_as_str_stable() {
        assert_eq!(ControlState::Resolved.as_str(), "resolved");
        assert_eq!(ControlState::Instantiated.to_string(), "instantiated");
    }

    // ---- RestartSemantics / LifecyclePolicy ----

    #[test]
    fn restart_semantics_default_is_reuse_plan() {
        assert_eq!(RestartSemantics::default(), RestartSemantics::ReusePlan);
    }

    #[test]
    fn lifecycle_policy_default_auto_starts_with_reapply_handoff() {
        let p = LifecyclePolicy::default();
        assert!(p.auto_start);
        assert_eq!(p.restart_semantics, RestartSemantics::ReusePlan);
        assert_eq!(p.reset_policy, ResetPolicy::ReapplyHandoff);
    }

    // ---- ProfileSelection / BootSelection ----

    #[test]
    fn profile_selection_new_unpinned() {
        let p = ProfileSelection::new("linux-direct-v1");
        assert_eq!(p.profile_id, "linux-direct-v1");
        assert_eq!(p.version_pin, None);
    }

    #[test]
    fn profile_selection_pinned_records_version() {
        let p = ProfileSelection::pinned("linux-direct-v1", 1);
        assert_eq!(p.version_pin, Some(1));
    }

    #[test]
    fn boot_selection_defaults_are_sane() {
        let b = BootSelection::new("linux-direct-v1");
        assert_eq!(b.provider_id, "linux-direct-v1");
        assert_eq!(b.fallback_policy, FallbackPolicy::default());
    }

    // ---- ArtifactRef / ArtifactSourceRef ----

    #[test]
    fn artifact_source_ref_kind_str_covers_all_variants() {
        assert_eq!(ArtifactSourceRef::Inline(vec![]).kind_str(), "inline");
        assert_eq!(ArtifactSourceRef::Path("/kernel".into()).kind_str(), "path");
        assert_eq!(
            ArtifactSourceRef::Url("http://example/k".into()).kind_str(),
            "url"
        );
    }

    // ---- CapabilityPolicy ----

    #[test]
    fn capability_policy_translates_to_capability_set() {
        let p = CapabilityPolicy {
            artifact_read: true,
            network_read: true,
            ..Default::default()
        };
        let s = p.to_capability_set();
        assert!(s.artifact_read);
        assert!(s.network_read);
        assert!(!s.storage_write);
    }

    // ---- MachineSpecification builder ----

    #[test]
    fn machine_specification_defaults() {
        let spec = MachineSpecification::new(
            ProfileSelection::new("linux-direct-v1"),
            BootSelection::new("linux-direct-v1"),
        );
        assert_eq!(spec.spec_version, SPEC_VERSION);
        assert!(spec.machine_id.is_none());
        assert!(spec.devices.is_empty());
        assert!(spec.artifacts.is_empty());
        assert_eq!(spec.determinism.mode, DeterminismMode::BestEffort);
    }

    #[test]
    fn machine_specification_builder_methods() {
        let spec = MachineSpecification::new(
            ProfileSelection::new("linux-direct-v1"),
            BootSelection::new("linux-direct-v1"),
        )
        .with_machine_id("m0")
        .with_device(DeviceSpec::new(
            "pit",
            "8253-pit",
            vec![DeviceClass::Timer],
        ))
        .with_artifact(ArtifactRef {
            artifact_id: "kernel".into(),
            artifact_type: ArtifactType::LinuxKernel,
            source: ArtifactSourceRef::Path("/assets/bzImage".into()),
            expected_hash: None,
            format_hint: Some("bzImage".into()),
        });
        assert_eq!(spec.machine_id.as_deref(), Some("m0"));
        assert_eq!(spec.devices.len(), 1);
        assert_eq!(spec.artifacts.len(), 1);
        assert_eq!(spec.artifact("kernel").unwrap().artifact_id, "kernel");
        assert!(spec.artifact("initrd").is_none());
    }

    // ---- ResolvedArtifact ----

    #[test]
    fn resolved_artifact_size_matches_bytes_len() {
        let ra = ResolvedArtifact {
            artifact_id: "kernel".into(),
            artifact_type: ArtifactType::LinuxKernel,
            bytes: vec![0u8; 4096],
            content_hash: Some("sha256:0".into()),
            format_hint: None,
            trust_state: TrustState::Unverified,
            source_kind: "path",
        };
        assert_eq!(ra.size_bytes(), 4096);
    }

    // ---- Spec version ----

    #[test]
    fn spec_version_is_one() {
        assert_eq!(SPEC_VERSION, 1);
    }

    // ---- serde roundtrip ----

    #[test]
    fn spec_json_roundtrip_preserves_fields() {
        let spec = MachineSpecification::new(
            ProfileSelection::pinned("linux-direct-v1", 1),
            BootSelection::new("linux-direct-v1"),
        )
        .with_machine_id("m0")
        .with_guest_memory_bytes(128 * 1024 * 1024)
        .with_device(DeviceSpec::new(
            "pit",
            "8253",
            vec![DeviceClass::Timer],
        ))
        .with_artifact(ArtifactRef {
            artifact_id: "kernel".into(),
            artifact_type: ArtifactType::LinuxKernel,
            source: ArtifactSourceRef::Path("/assets/bzImage".into()),
            expected_hash: Some("sha256:deadbeef".into()),
            format_hint: Some("bzImage".into()),
        });
        let json = spec.to_json().unwrap();
        let parsed = MachineSpecification::from_json(&json).unwrap();
        assert_eq!(parsed, spec);
    }

    #[test]
    fn spec_json_output_is_pretty_and_readable() {
        let spec = MachineSpecification::new(
            ProfileSelection::new("linux-direct-v1"),
            BootSelection::new("linux-direct-v1"),
        );
        let json = spec.to_json().unwrap();
        // Pretty-printed JSON has newlines and the field names we expect.
        assert!(json.contains("\n"));
        assert!(json.contains("\"spec_version\""));
        assert!(json.contains("\"profile\""));
        assert!(json.contains("\"boot\""));
    }

    #[test]
    fn manifest_json_roundtrip() {
        let manifest = MachineManifest {
            machine_id: "m0".into(),
            spec_version: SPEC_VERSION,
            resolved_profile_id: "linux-direct-v1".into(),
            resolved_profile_version: 1,
            resolved_provider_id: "linux-direct-v1".into(),
            artifact_hashes: vec![ArtifactHashEntry {
                artifact_id: "kernel".into(),
                artifact_type: ArtifactType::LinuxKernel,
                size_bytes: 4096,
                content_hash: Some("sha256:abc".into()),
                trust_state: TrustState::Verified,
            }],
            attached_devices: vec![],
            effective_capabilities: crate::boot::CapabilitySet::default(),
            persistence_summary: PersistencePolicy::default(),
            determinism_summary: DeterminismMode::BestEffort,
            warnings: vec!["test warning".into()],
            logical_version: 3,
        };
        let json = manifest.to_json().unwrap();
        let parsed = MachineManifest::from_json(&json).unwrap();
        assert_eq!(parsed, manifest);
    }

    #[test]
    fn spec_from_json_rejects_malformed_input() {
        let err = MachineSpecification::from_json("not valid json").unwrap_err();
        let _ = err; // we just care that from_json returns Err.
    }
}
