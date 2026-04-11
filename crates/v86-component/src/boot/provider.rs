#![allow(dead_code)]
//! `BootProvider` trait.
//!
//! Every boot strategy implements this trait.  Operations are pure
//! transformations on `BootRequest` / `BootHandoff` data: providers
//! never mutate v86 substrate state directly, never do I/O, and
//! never call other providers.  Chaining happens via the manager
//! using `BootStageResult::Chain(NextStageRequest)`.
//!
//! See §22.2.4 and §22.9 of the boot component design.

use super::types::{
    BootError, BootReport, BootRequest, BootStageResult, ProviderMetadata, ValidationResult,
};

pub trait BootProvider {
    /// Static description of the provider — id, version, supported
    /// profiles, required artifact types, required capabilities.
    /// Driven from a const so the manager can call it without ever
    /// constructing the provider.
    fn metadata(&self) -> ProviderMetadata;

    /// Validate that the request is well-formed for this provider.
    /// Cheap, side-effect-free, must not access guest memory.
    /// Failures here surface as `BootError::ProfileIncompatibility`,
    /// `BootError::ArtifactMissing`, etc., before the manager
    /// attempts to prepare.
    fn validate(&self, req: &BootRequest) -> ValidationResult;

    /// Construct a `BootHandoff` (or a `Chain` request to a
    /// different provider).  Must NOT mutate substrate state — the
    /// manager applies the returned handoff via `apply::apply_handoff`.
    fn prepare(&self, req: &BootRequest) -> Result<BootStageResult, BootError>;

    /// Diagnostic report after `prepare`.  Used by the manager to
    /// populate `BootDiagnostics`.
    fn report(&self) -> BootReport;
}
