// ---------------------------------------------------------------------
// InitConfig — design §6.3
// ---------------------------------------------------------------------

use alloc::string::String;
use alloc::vec::Vec;

use wasmos_capability::Requirement;

/// The high-level shape from design §6.3 — desired state and policy.
/// Every field is an `Option` so callers only populate what they mean
/// to constrain; unset fields are resolver defaults.
///
/// The serialization format is deliberately not fixed by Phase 1. The
/// core-Wasm `init` entry takes a `(ptr, len)` byte frame; Phase 1
/// decodes a minimal TLV envelope carrying an `InitConfig` that later
/// phases can extend without ABI churn (see [`crate::decode_config`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InitConfig {
    /// Desired runtime characteristics — memory limits, engine flags,
    /// provisioning intent. See design §4 (adopt vs provision modes).
    pub runtime: Option<RuntimeIntent>,
    /// Desired system: the capabilities the operator asked for.
    pub desired_system: Vec<Requirement>,
    /// Security / policy DSL. Free-form for Phase 1.
    pub security_policy: Vec<(String, String)>,
    /// Module load policy (signature enforcement, allowlist, …).
    pub module_policy: Vec<(String, String)>,
    /// Logging preferences.
    pub logging: Vec<(String, String)>,
    /// Audit preferences.
    pub audit: Vec<(String, String)>,
    /// Storage preferences.
    pub storage: Vec<(String, String)>,
    /// Networking preferences.
    pub networking: Vec<(String, String)>,
    /// Control-plane component identifier (Phase 9 consumer).
    pub control_plane: Option<String>,
}

/// Runtime intent as expressed in config. The distinction between
/// "want X" (here) and "have X" ([`wasmos_machine::BootstrapCapabilities`])
/// is design §5's core clarity: they are three concepts (Wants,
/// Capabilities, Provisionability) and must not be conflated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeIntent {
    /// Which runtime provider the operator wants (Wasmtime, WAMR, …).
    pub provider: Option<String>,
    /// Feature flags the operator wants enabled (design §5 Wants).
    pub features_wanted: Vec<String>,
    /// Whether the runtime is adoptable-only (design §4.1) or the
    /// launcher can influence its creation (§4.2). Adopt mode = false;
    /// provision mode = true.
    pub allow_provisioning: bool,
}
