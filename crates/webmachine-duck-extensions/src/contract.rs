// SPDX-License-Identifier: MIT
//
// This module is a port of the `datalink-contract` crate from
// <https://github.com/tegmentum/datalink> (path
// `crates/datalink-contract/src/lib.rs`), copyright the datalink authors,
// distributed under the MIT license. The original doc-comments are preserved
// verbatim below where they describe the contract semantics; the wrapping
// error type (`ContractMismatchError`) and the `verify_contract` seam are
// this-crate-original glue for the `LoaderError::ContractMismatch` shape
// documented in `phase4-ducklink-design.json` / `option_b.wit_interface_shape`.
//
// Rationale for porting rather than depending on the upstream git-crate:
//   * upstream pins wasmtime 46, this workspace pins 45; the API surface
//     used here (`Component::component_type().imports(engine)`) is stable
//     across both, so the port is a two-function copy;
//   * Phase 4 sign-off item requires this workspace to be self-contained
//     for the loader contract (no cargo-git deps in the hot path);
//   * Phase 2 will layer WIT bindings on top of these helpers — vendoring
//     lets us extend the surface (e.g. add a `verify_contract` seam that
//     returns a typed [`ContractMismatchError`]) without upstream churn.

//! `datalink-contract` port — the shared runtime WIT contract-version load
//! guard for the ducklink wasm-component host, folded into
//! `webmachine-duck-extensions` for the Phase 2 embedded loader.
//!
//! The host loads wasm **components** that import a versioned WIT package
//! (`duckdb:extension@MAJOR.minor.patch`). When the canonical WIT moves to a
//! new MAJOR, an old component compiled against the previous major is
//! ABI-incompatible: instantiating it would either trap with a cryptic
//! wasmtime type-mismatch, or — worse, for the legacy *unversioned* case
//! where the import names happen to still line up — silently marshal
//! corrupted values (a rich-types bump can shift enum discriminants without
//! changing the import names).
//!
//! This module is the runtime-observable guard that the host calls BEFORE
//! instantiating a component: it introspects the component's imported
//! package `@MAJOR` and rejects any component whose major differs from the
//! host's (or that imports the package unversioned/legacy) with a clear,
//! actionable error.
//!
//! It is generic over the package name so the same logic can back an
//! eventual sibling loader (`sqlink:wasm` in the upstream is one example);
//! for `webmachine-duck-extensions` at Phase 1, the package is fixed to
//! [`DUCKDB_EXTENSION_PACKAGE`] and the host major to
//! [`DUCKDB_EXTENSION_MAJOR`], matching the four scalar extensions in
//! `examples/tools/duckdb-extensions.catalog.json`.
//!
//! NOTE: the AUTHORITATIVE content-addressed contract identity (the
//! witcanon `CONTRACT_DIGEST`, computed at build time over the canonical
//! WIT bytes) is SEPARATE and stays per-repo — the runtime cannot recompute
//! a *loaded* component's WIT digest, so this `@MAJOR` guard is the runtime
//! PROXY for it. This module is only that runtime proxy; the digest is
//! enforced at catalog-verify time in each repo.

use wasmtime::component::Component;
use wasmtime::Engine;

/// The contract package name the four scalar extensions
/// (aba, ascii85, atbash, base45) import — matches the `contract.package`
/// field in `examples/tools/duckdb-extensions.catalog.json`.
pub const DUCKDB_EXTENSION_PACKAGE: &str = "duckdb:extension";

/// The contract MAJOR this host speaks — matches `contract.major` in the
/// same catalog. Phase 2's `duckdb:extension-loader` WIT world is
/// `duckdb:extension@2`.
pub const DUCKDB_EXTENSION_MAJOR: u64 = 2;

/// The WIT contract MAJOR a component targets, read from its imported
/// package ids, for the given `package` (e.g. `"duckdb:extension"`).
///
/// Returns:
///   - `Some(major)` if it imports `<package>/...@MAJOR.minor.patch`
///   - `None` if it imports the package UNVERSIONED (legacy, pre-versioning)
///     — or imports nothing from `<package>` at all (in practice every
///     loadable extension imports at least one interface from its contract
///     package).
///
/// The introspection uses `component.component_type().imports(engine)`,
/// whose instance names look like `duckdb:extension/runtime@2.0.0` or, for
/// a legacy component, `duckdb:extension/runtime` (no version).
pub fn component_contract_major(
    engine: &Engine,
    component: &Component,
    package: &str,
) -> Option<u64> {
    for (name, _) in component.component_type().imports(engine) {
        // `name` is an instance import like `<package>/<iface>@MAJOR.minor.patch`
        // or, for a legacy/unversioned component, `<package>/<iface>`.
        let pkg = name.split('/').next().unwrap_or(name);
        if pkg.starts_with(package) {
            return match name.rsplit_once('@') {
                Some((_, ver)) => ver.split('.').next().and_then(|m| m.parse::<u64>().ok()),
                None => None, // unversioned -> legacy
            };
        }
    }
    None
}

/// The contract `(major, minor)` a component targets, read from its imported
/// package ids, for the given `package` (e.g. `"duckdb:extension"`).
///
/// Returns:
///   - `Some((major, minor))` if it imports `<package>/...@MAJOR.MINOR.x`;
///     `minor` is the MAX minor across the package's interface imports (a
///     2.1 component imports the new `@2.1.x` interfaces -> minor 1; an
///     existing 2.0 component imports everything `@2.0.x` -> minor 0).
///   - `None` if it imports the package UNVERSIONED (legacy pre-versioning)
///     — or imports nothing from `<package>` at all.
///
/// This is the MINOR-granular companion to [`component_contract_major`]:
/// MINORs are ADDITIVE, so a host at `MAJOR.minor` can load any component
/// built at `MAJOR.k` for `k <= minor`, but NOT one built at a higher minor
/// (it imports interfaces the host does not provide).
pub fn component_contract_version(
    engine: &Engine,
    component: &Component,
    package: &str,
) -> Option<(u64, u64)> {
    let mut found: Option<(u64, u64)> = None;
    for (name, _) in component.component_type().imports(engine) {
        let pkg = name.split('/').next().unwrap_or(name);
        if !pkg.starts_with(package) {
            continue;
        }
        let ver = match name.rsplit_once('@') {
            Some((_, ver)) => ver,
            None => return None, // unversioned -> legacy
        };
        let mut parts = ver.split('.');
        let major = parts.next().and_then(|m| m.parse::<u64>().ok());
        let minor = parts.next().and_then(|m| m.parse::<u64>().ok()).unwrap_or(0);
        if let Some(major) = major {
            found = match found {
                // Keep the highest (major, minor) seen for the contract package.
                Some(cur) if cur >= (major, minor) => Some(cur),
                _ => Some((major, minor)),
            };
        }
    }
    found
}

/// Typed error surfaced by [`verify_contract`] and the pure-Rust
/// [`check_component_contract`] / [`check_component_version`] wrappers.
///
/// The upstream datalink-contract returns `anyhow::Result<()>`; keeping a
/// typed error here lets [`crate::LoaderError`]'s `ContractMismatch`
/// variant carry a structured message without stringly-typing the whole
/// path. `Display` reproduces the upstream's actionable text verbatim so
/// operator-facing logs match ducklink's phrasing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractMismatchError {
    /// The rendered upstream message: friendly, actionable, mentions the
    /// extension name and both host and imported majors/minors.
    pub message: String,
}

impl std::fmt::Display for ContractMismatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ContractMismatchError {}

/// Loader pre-check: given the `imported_major` a component targets (as
/// returned by [`component_contract_major`]) and the `host_major` the host
/// speaks, return `Ok(())` iff they match, else a clear, actionable error
/// BEFORE instantiation.
///
/// Wasmtime would itself reject a truly mismatched component at instantiate
/// time, but with a cryptic type-mismatch trap; this gives the friendly
/// message and explicitly catches the unversioned/legacy case (which can
/// silently marshal corrupted values because a rich-types bump shifts enum
/// discriminants without changing the import names).
pub fn check_component_contract(
    imported_major: Option<u64>,
    host_major: u64,
    package: &str,
    ext_name: &str,
) -> Result<(), ContractMismatchError> {
    match imported_major {
        Some(major) if major == host_major => Ok(()),
        Some(major) => Err(ContractMismatchError {
            message: format!(
                "extension '{ext_name}' targets {package} contract {major}.x but this host \
                 speaks contract {host_major}.x; rebuild it against the current WIT (or use \
                 the matching host version)"
            ),
        }),
        None => Err(ContractMismatchError {
            message: format!(
                "extension '{ext_name}' targets an UNVERSIONED {package} contract (legacy, \
                 pre-versioning) but this host speaks contract {host_major}.x; rebuild it \
                 against the current WIT (or use the matching host version)"
            ),
        }),
    }
}

/// Minor-aware loader pre-check: given the `imported` `(major, minor)` a
/// component targets (as returned by [`component_contract_version`]) and
/// the host's `(host_major, host_minor)`, return `Ok(())` iff the component
/// can load, else a clear, actionable error BEFORE instantiation.
///
/// This is the full guard, subsuming [`check_component_contract`]:
///   - MAJOR mismatch + UNVERSIONED/legacy -> delegated to
///     [`check_component_contract`] (message + behavior preserved EXACTLY).
///   - SAME major but the component needs a HIGHER minor than the host
///     provides -> rejected: it imports interfaces the host does not
///     provide, so wasmtime would otherwise fail at instantiate with a
///     cryptic missing-import error. A LOWER or EQUAL minor is fine —
///     MINORs are additive.
pub fn check_component_version(
    imported: Option<(u64, u64)>,
    host_major: u64,
    host_minor: u64,
    package: &str,
    ext_name: &str,
) -> Result<(), ContractMismatchError> {
    check_component_contract(
        imported.map(|(major, _)| major),
        host_major,
        package,
        ext_name,
    )?;

    if let Some((cmajor, cminor)) = imported {
        if cmajor == host_major && cminor > host_minor {
            return Err(ContractMismatchError {
                message: format!(
                    "extension '{ext_name}' needs {package} contract >= {cmajor}.{cminor} but this \
                     host speaks {host_major}.{host_minor}; upgrade the host (or use a build \
                     targeting {host_major}.{host_minor})"
                ),
            });
        }
    }
    Ok(())
}

/// End-to-end contract verification for a *loaded* component: introspect
/// the `(major, minor)` it imports, then check against the host's
/// `(host_major, host_minor)`.
///
/// This is the seam Phase 2's host impl will call between
/// `Component::new(&engine, bytes)` and `Linker::instantiate_async(...)`.
/// Kept here (rather than inside the future host impl) so the same guard
/// is reachable from tests that want to prove contract enforcement without
/// spinning up a `Store` or a wasi context.
pub fn verify_contract(
    engine: &Engine,
    component: &Component,
    package: &str,
    host_major: u64,
    host_minor: u64,
    ext_name: &str,
) -> Result<(), ContractMismatchError> {
    let imported = component_contract_version(engine, component, package);
    check_component_version(imported, host_major, host_minor, package, ext_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Tests below are the upstream datalink-contract's exact assertions
    // (see ~/git/datalink/crates/datalink-contract/src/lib.rs), preserved
    // so future rebases against upstream can spot behavioral drift.

    #[test]
    fn matching_major_is_ok() {
        assert!(check_component_contract(Some(2), 2, "duckdb:extension", "foo").is_ok());
        assert!(check_component_contract(Some(0), 0, "sqlink:wasm", "foo").is_ok());
    }

    #[test]
    fn mismatched_major_is_rejected_with_message() {
        let err = check_component_contract(Some(1), 2, "duckdb:extension", "foo")
            .unwrap_err()
            .to_string();
        assert!(err.contains("foo"));
        assert!(err.contains("duckdb:extension contract 1.x"));
        assert!(err.contains("contract 2.x"));
    }

    #[test]
    fn unversioned_is_rejected_as_legacy() {
        let err = check_component_contract(None, 0, "sqlink:wasm", "bar")
            .unwrap_err()
            .to_string();
        assert!(err.contains("bar"));
        assert!(err.contains("UNVERSIONED"));
        assert!(err.contains("sqlink:wasm"));
    }

    #[test]
    fn minor_equal_is_ok() {
        assert!(check_component_version(Some((2, 1)), 2, 1, "duckdb:extension", "foo").is_ok());
    }

    #[test]
    fn minor_lower_is_ok() {
        assert!(check_component_version(Some((2, 0)), 2, 1, "duckdb:extension", "foo").is_ok());
    }

    #[test]
    fn minor_higher_is_rejected_with_message() {
        let err = check_component_version(Some((2, 1)), 2, 0, "duckdb:extension", "needs_copy")
            .unwrap_err()
            .to_string();
        assert!(err.contains("needs_copy"));
        assert!(err.contains("needs duckdb:extension contract >= 2.1"));
        assert!(err.contains("speaks 2.0"));
    }

    #[test]
    fn minor_guard_preserves_major_and_legacy_behavior() {
        let major = check_component_version(Some((1, 5)), 2, 1, "duckdb:extension", "foo")
            .unwrap_err()
            .to_string();
        assert!(major.contains("duckdb:extension contract 1.x"));
        assert!(major.contains("contract 2.x"));

        let legacy = check_component_version(None, 2, 1, "sqlink:wasm", "bar")
            .unwrap_err()
            .to_string();
        assert!(legacy.contains("UNVERSIONED"));
        assert!(legacy.contains("sqlink:wasm"));
    }

    // Wasmtime-facing tests — `verify_contract` on an actual loaded
    // component. Uses the wat-driven synthesis of a component whose
    // component_type().imports() names line up with the shapes the
    // extractors expect. This does not instantiate; it only reads the
    // type surface.

    #[test]
    fn verify_contract_accepts_matching_version() {
        // Component that imports `duckdb:extension/runtime@2.0.0`.
        let wat = r#"
            (component
              (import "duckdb:extension/runtime@2.0.0" (instance
                (export "noop" (func))
              ))
            )
        "#;
        let bytes = wat::parse_str(wat).unwrap();
        let engine = Engine::default();
        let component = Component::new(&engine, &bytes).unwrap();
        verify_contract(&engine, &component, "duckdb:extension", 2, 0, "test").unwrap();
    }

    #[test]
    fn verify_contract_rejects_higher_minor() {
        let wat = r#"
            (component
              (import "duckdb:extension/runtime@2.1.0" (instance
                (export "noop" (func))
              ))
            )
        "#;
        let bytes = wat::parse_str(wat).unwrap();
        let engine = Engine::default();
        let component = Component::new(&engine, &bytes).unwrap();
        let err = verify_contract(&engine, &component, "duckdb:extension", 2, 0, "needs_new")
            .unwrap_err();
        assert!(err.message.contains("needs_new"));
        assert!(err.message.contains("2.1"));
    }

    #[test]
    fn verify_contract_rejects_wrong_major() {
        let wat = r#"
            (component
              (import "duckdb:extension/runtime@1.0.0" (instance
                (export "noop" (func))
              ))
            )
        "#;
        let bytes = wat::parse_str(wat).unwrap();
        let engine = Engine::default();
        let component = Component::new(&engine, &bytes).unwrap();
        let err = verify_contract(&engine, &component, "duckdb:extension", 2, 0, "old_ext")
            .unwrap_err();
        assert!(err.message.contains("old_ext"));
        assert!(err.message.contains("1.x"));
    }

    #[test]
    fn verify_contract_rejects_unversioned_legacy() {
        // No `@version` on the import — this is the legacy case that would
        // otherwise silently marshal corrupted values.
        let wat = r#"
            (component
              (import "duckdb:extension/runtime" (instance
                (export "noop" (func))
              ))
            )
        "#;
        let bytes = wat::parse_str(wat).unwrap();
        let engine = Engine::default();
        let component = Component::new(&engine, &bytes).unwrap();
        let err = verify_contract(&engine, &component, "duckdb:extension", 2, 0, "legacy")
            .unwrap_err();
        assert!(err.message.contains("UNVERSIONED"));
    }
}
