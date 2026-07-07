// SPDX-License-Identifier: BSD-2-Clause AND MIT
//
// Portions of this crate — specifically the `contract` module's
// `component_contract_major`, `component_contract_version`,
// `check_component_contract`, and `check_component_version` functions — are
// ported from the `datalink-contract` crate at
// <https://github.com/tegmentum/datalink> (path
// `crates/datalink-contract/src/lib.rs`), copyright the datalink authors,
// distributed under the MIT license. The port preserves that license on the
// vendored code; original doc-comments are kept verbatim where they describe
// contract semantics that Phase 2 (extension-loader WIT + host impl) will
// consume unchanged.
//
// The rest of the crate — catalog, registry, error taxonomy, integration
// tests — is original and follows the workspace's BSD-2-Clause license.

//! # webmachine-duck-extensions — Phase 1 of Option B
//!
//! Pure-Rust, no-WIT contract layer for the duck-extension loader that Phase 2
//! folds into `webmachine-runtime` as a broker sibling of `webauthn-broker`.
//! This crate isolates the pieces that are useful to Phase 2 (catalog parse,
//! name → digest resolution, content-store trait, contract-version guard) from
//! the pieces that are not (async host impl, WIT-generated bindings, resource
//! handles into a wasmtime `Store`). Phase 2 imports this crate and adds the
//! host impl + WIT bindings on top.
//!
//! ## Design outline (see also `scratchpad/phase4-ducklink-design.json`, key
//! `option_b`)
//!
//! - **Catalog**: [`ExtensionCatalog`] parses `name → content-digest` maps in
//!   the same shape as `examples/tools/duckdb-extensions.catalog.json`. The
//!   deserializer is tolerant of extra fields (kind/functions/proof/version)
//!   so the on-disk file can grow without breaking loads.
//! - **Registry**: [`ExtensionRegistry`] takes a catalog + a [`ContentStore`]
//!   and resolves `LOAD <name>` into `(name, digest, wasm bytes)`. Callers own
//!   the ContentStore (webmachine-execd will plug its `ArtifactCache` in
//!   during Phase 3); the crate stays free of that dependency.
//! - **Contract guard**: [`contract::verify_contract`] wraps the vendored
//!   `check_component_version` in a wasmtime-aware seam that Phase 2's host
//!   impl calls between `Component::new` and `Linker::instantiate_async`.
//! - **Loader error taxonomy**: [`LoaderError`] is a superset of the WIT
//!   `loader-error` enum described in `phase4-ducklink-design.json` /
//!   `wit_interface_shape`. Each variant carries the payload that Phase 2's
//!   WIT boundary is going to want to surface as diagnostic text.
//!
//! ## What Phase 1 explicitly does NOT do
//!
//! - No WIT definition of `duckdb:extension-loader` — that is Phase 2.
//! - No `wasmtime::Store` ownership, no host impl, no `add_to_linker`.
//! - No nested-component instantiation. The `verify_contract` helper reads
//!   the component's *type*; it does not build it. Test scaffolding in
//!   `tests/scalars.rs` therefore does not need to compile real DuckDB
//!   extensions — it feeds dummy bytes to a mock ContentStore and asserts
//!   the pure-Rust paths.

pub mod catalog;
pub mod contract;
pub mod error;
pub mod registry;

pub use catalog::{ContentDigest, ExtensionCatalog, ExtensionEntry};
pub use contract::{
    check_component_contract, check_component_version, component_contract_major,
    component_contract_version, verify_contract, ContractMismatchError, DUCKDB_EXTENSION_PACKAGE,
    DUCKDB_EXTENSION_MAJOR,
};
pub use error::{LoaderError, StoreError};
pub use registry::{ContentStore, ExtensionRegistry, LoadedExtension};
