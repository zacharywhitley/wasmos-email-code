//! Runtime identity + version dimensions (ADR §11, §14, §38).
//!
//! Three independent concepts, never collapsed into one number:
//!
//! 1. [`RuntimeApiVersion`] — the wasmos execution contract version.
//!    Applications care about this; changes are rare.
//! 2. `implementation` + `implementation_version` on [`RuntimeMetadata`]
//!    — the underlying runtime (wasmtime 48.0.x today). Consumers
//!    should normally not read these except for diagnostics.
//! 3. [`crate::RuntimeCapabilities`] — namespaced capability ids.
//!    Applications test these, never the version.

use std::borrow::Cow;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::capability::RuntimeCapabilities;

/// The wasmos runtime API version this runtime satisfies. Applications
/// declare a required minimum in a manifest via
/// `wasmos-runtime-api: ">=1"` (ADR §56).
///
/// Bumped only on breaking changes to the execution contract itself —
/// not on wasmtime patch/major upgrades, and not on capability
/// additions.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RuntimeApiVersion(u32);

impl RuntimeApiVersion {
    /// Construct at a specific version.
    pub const fn new(version: u32) -> Self {
        Self(version)
    }
    /// The version numeral.
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for RuntimeApiVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The distribution channel this runtime was built for. Reported in
/// diagnostics and telemetry; not a load-bearing decision surface —
/// applications should not condition on it. See ADR §10 for the
/// channel model.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeChannel {
    /// Default production channel — conservative, LTS-tracking. Today
    /// this is wasmtime 48.x.
    Lts,
    /// Latest wasmtime major that wasmos has validated. May experience
    /// more frequent implementation changes.
    Edge,
    /// CI-only channel tracking wasmtime `main`. Not for production
    /// distribution — purpose is early breakage warning (ADR §10.3).
    Dev,
}

impl fmt::Display for RuntimeChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lts => f.write_str("lts"),
            Self::Edge => f.write_str("edge"),
            Self::Dev => f.write_str("dev"),
        }
    }
}

/// The full runtime identity, exposed via [`crate::Runtime::metadata`].
///
/// Used for diagnostics, bug reports, telemetry, compatibility reports,
/// runtime-private cache keys, and reproducibility (ADR §14). Emitted
/// by the `wasmos runtime info` CLI equivalent (ADR §38).
///
/// **Applications should not read `implementation` / `implementation_version`
/// for feature detection** — use [`Self::capabilities`] instead.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RuntimeMetadata {
    /// The wasmos-runtime-api version this runtime speaks.
    pub api_version: RuntimeApiVersion,
    /// Short implementation name. `"wasmtime"` for the LTS + edge
    /// adapters shipped in this workspace. Adapters MAY choose their
    /// own name.
    pub implementation: Cow<'static, str>,
    /// Implementation version string. For wasmtime adapters, the
    /// wasmtime semver (`"48.0.1"`). Format is per-implementation.
    pub implementation_version: Cow<'static, str>,
    /// Which distribution channel this runtime was built for.
    pub channel: RuntimeChannel,
    /// The capability set this runtime provides. See ADR §12 —
    /// applications test capabilities, not the implementation version.
    pub capabilities: RuntimeCapabilities,
    /// The adapter crate name + version (e.g.
    /// `"wasmos-runtime-wasmtime-v48 0.1.0"`). Distinct from
    /// `implementation` + `implementation_version` — the adapter is
    /// wasmos code; the implementation is the underlying runtime.
    /// Bug reports need both.
    pub adapter: Cow<'static, str>,
}

impl RuntimeMetadata {
    /// Access the capability set. Sugar for `&self.capabilities`; the
    /// primary path applications take from metadata into capability
    /// testing.
    pub fn capabilities(&self) -> &RuntimeCapabilities {
        &self.capabilities
    }
}

impl fmt::Display for RuntimeMetadata {
    /// Render in the format emitted by the `wasmos runtime info`
    /// CLI (ADR §38). Multi-line; not a config-round-trippable format
    /// (use serde-json for that).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "WasmOS Runtime")?;
        writeln!(f)?;
        writeln!(f, "API:             {}", self.api_version)?;
        writeln!(f, "Channel:         {}", self.channel)?;
        writeln!(f, "Implementation:  {}", self.implementation)?;
        writeln!(f, "Version:         {}", self.implementation_version)?;
        writeln!(f, "Adapter:         {}", self.adapter)?;
        writeln!(f)?;
        writeln!(f, "Capabilities:")?;
        for cap in self.capabilities.iter() {
            writeln!(f, "  {}", cap)?;
        }
        Ok(())
    }
}
