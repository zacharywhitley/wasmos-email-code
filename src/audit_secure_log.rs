//! Re-export shim over [`wasmos_audit_secure_log`] — ADR-0029
//! Phase 5.1a extraction.
//!
//! The full [`SecureLogAdapter`] implementation now lives in the
//! standalone `wasmos-audit-secure-log` crate. This module
//! preserves the historical `wasmos_runtime::audit_secure_log::*`
//! path so every existing consumer (bootstrap, wasmos-daemon,
//! tests) keeps compiling untouched. New consumers SHOULD depend
//! on `wasmos-audit-secure-log` directly — it has zero wasmtime
//! coupling and no need to pull the whole runtime crate.
//!
//! Same shape [`crate::sql`], [`crate::procedures`], and
//! [`crate::projections`] use to re-export from extracted
//! crates; identical pattern.

pub use wasmos_audit_secure_log::*;
