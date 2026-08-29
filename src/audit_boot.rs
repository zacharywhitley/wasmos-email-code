//! Re-export shim over [`wasmos_audit_boot`] — ADR-0029 Phase 5.1b
//! extraction.
//!
//! The audit-boot machinery now lives in the standalone
//! `wasmos-audit-boot` crate (Cargo path
//! `crates/wasmos-audit-boot/`). This module preserves the
//! historical `wasmos_runtime::audit_boot::*` path so every
//! existing consumer (bootstrap, wasmos-daemon, tests, doc-links
//! from crates/wasmos-sql, crates/wasmos-daemon) keeps compiling
//! untouched.
//!
//! ## Shape
//!
//! The extracted crate exports only *primitive-taking* fns
//! ([`resolve_audit_storage_path`], [`resolve_audit_tenant`],
//! [`build_audit_wiring_from_parts`]) because
//! [`crate::configuration::SystemConfiguration`] is deeply
//! wasmtime-coupled (its own imports name
//! `wasmtime::component::{Component, Linker, ResourceTable}` +
//! `wasmtime::{Engine, Store}` at the top of the source file).
//! Extracting audit-boot with the pre-Phase-5.1b
//! `&SystemConfiguration`-taking public API would have just
//! moved the wasmtime dep to the new crate.
//!
//! The *SystemConfiguration-taking* convenience wrappers
//! ([`load_audit_storage_path`], [`load_audit_tenant`],
//! [`build_audit_wiring`]) stay HERE — one-line adapters over
//! the primitive-taking API from the extracted crate. Every
//! existing caller (`src/bootstrap/mod.rs` has two call sites)
//! keeps working via these wrappers without a per-caller change.

pub use wasmos_audit_boot::*;

use crate::configuration::SystemConfiguration;

/// SystemConfiguration-taking convenience wrapper over
/// [`wasmos_audit_boot::resolve_audit_storage_path`]. Kept in the
/// runtime crate because `SystemConfiguration` is
/// wasmtime-coupled; the extracted crate ships the
/// primitive-taking version.
#[must_use]
pub fn load_audit_storage_path(cfg: &SystemConfiguration) -> Option<String> {
    wasmos_audit_boot::resolve_audit_storage_path(&cfg.body, &cfg.body_content_type)
}

/// SystemConfiguration-taking convenience wrapper over
/// [`wasmos_audit_boot::resolve_audit_tenant`]. Kept in the
/// runtime crate for the same reason as
/// [`load_audit_storage_path`].
#[must_use]
pub fn load_audit_tenant(cfg: &SystemConfiguration) -> String {
    wasmos_audit_boot::resolve_audit_tenant(&cfg.body, &cfg.body_content_type)
}

/// SystemConfiguration-taking convenience wrapper over
/// [`wasmos_audit_boot::build_audit_wiring_from_parts`]. Kept
/// in the runtime crate for the same reason as
/// [`load_audit_storage_path`]. Bootstrap's two `build_audit_wiring(&cfg)`
/// call sites continue to work through this shim.
#[must_use]
pub fn build_audit_wiring(cfg: &SystemConfiguration) -> AuditWiring {
    let tenant = load_audit_tenant(cfg);
    let storage_path = load_audit_storage_path(cfg);
    wasmos_audit_boot::build_audit_wiring_from_parts(tenant, storage_path)
}
