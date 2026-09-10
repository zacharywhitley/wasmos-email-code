//! wasmos-compose-guest — ergonomic guest wrapper around the
//! `sys:compose/plan@1.0.0` + `sys:compose/emit@1.0.0` WIT
//! imports.
//!
//! A downstream `wasm32-wasip2` cdylib depends on this crate,
//! then calls:
//!
//! ```ignore
//! use wasmos_compose_guest::{compose, empty_plan};
//!
//! let plan = empty_plan("root");
//! let result = compose(&plan).expect("compose failed");
//! // result.digest is the 32-byte SHA-256 of the composed
//! // component; result.emit_key is the ADR-0030 emit-key
//! // derived from the plan's canonical CBOR.
//! ```
//!
//! Everything below is wasm-only: the `wit_bindgen::generate!`
//! macro emits `#[link(wasm_import_module = ...)]` extern
//! declarations that only lower on `wasm32-*`. On native the
//! crate compiles to an empty rlib — the same shape
//! `wasmos-chronos::store_sqlite_wit` uses for its wasm-only
//! sqlink imports.
//!
//! # Type re-exports
//!
//! The record / variant / enum types produced by wit-bindgen
//! (`PlanV1`, `ComponentSpec`, `ImportBinding`, `Policy`,
//! `CompositionResult`, `Error`, `ErrorCode`, ...) are re-exported
//! from the crate root so consumers don't have to walk the
//! `bindings::sys::compose::...` module tree the macro generates.
//!
//! # Ambient world requirement
//!
//! The downstream cdylib's own `world` must declare `import
//! sys:compose/plan@1.0.0;` and `import sys:compose/emit@1.0.0;`
//! (either directly or via `include` of a world that does) — the
//! component-model instantiation layer needs the imports named at
//! the outer component boundary. This crate's own
//! `wit_bindgen::generate!` invocation supplies the extern
//! declarations the wrapper functions call into, but does *not*
//! magically inject the imports into the consumer's outer world:
//! wit-bindgen emits the extern for the shared linker, and the
//! consumer's own `wit_bindgen::generate!` (or `cargo component`
//! target) is what surfaces the import at the component ABI.
//! Matching interface identities across the two expansions is
//! why they de-duplicate at link time.
//!
//! # Cross-target compilation
//!
//! - `cargo check` / `cargo build` on the host: empty rlib.
//!   `cargo test -p wasmos-compose-guest` runs the doctests and
//!   the native-side unit tests (helpers below that do not
//!   touch wit-bindgen).
//! - `cargo build --target wasm32-wasip2 -p wasmos-compose-guest`:
//!   generates the wit-bindgen expansion + emits the rlib with
//!   the wasm import externs baked in.
//!
//! # What lands next
//!
//! Runtime end-to-end: a downstream `wasm32-wasip2` cdylib
//! fixture (mirroring `examples/guest-demo-compose-consumer/` but
//! consuming *this* crate instead of hand-writing the wit-bindgen
//! call) that runs against `wasmos-compose-host` via
//! `wasmos-runtime`. The satisfier tests in the sibling
//! `wasmos-compose-host` crate already exercise the host-side
//! dispatch; the fixture would close the loop on the guest-side
//! ABI wrapper.

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::missing_panics_doc)]
#![allow(clippy::doc_markdown)]

// -----------------------------------------------------------------
// wasm-only: the wit-bindgen expansion + the wrapper API.
// -----------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(missing_docs)] // Docs can't be attached to macro-emitted
                       // variants / fields; the WIT files themselves are the
                       // canonical documentation for those.
mod component {
    // `generate_all` pulls in every world-referenced interface
    // (both `plan` and `emit` in `wit/world.wit`, plus the
    // transitive `types` interface both use). The `path:`
    // argument points at the crate-local WIT dep tree — kept
    // in-tree so the crate is self-contained and does not
    // depend on the outer wasmos workspace's `wit/deps/`
    // symlink layout.
    wit_bindgen::generate!({
        world: "compose-guest",
        path: "wit",
        generate_all,
    });

    // Bring the wit-bindgen-generated modules into scope for
    // the wrappers below. `bindings::sys::compose::{plan,
    // emit, types}` are what the macro emits.
    pub use self::sys::compose::{emit, plan, types};
}

// Re-export the raw wit-bindgen types + free functions at the
// crate root. Consumers get `wasmos_compose_guest::PlanV1`,
// `wasmos_compose_guest::compose(...)`, etc. without walking
// through `bindings::sys::compose::...`.
#[cfg(target_arch = "wasm32")]
pub use component::emit::{
    check_cache as check_cache_raw, compose as compose_raw, get_artifact as get_artifact_raw,
    CompositionResult,
};
#[cfg(target_arch = "wasm32")]
pub use component::plan::{
    compute_digest as compute_digest_raw, deserialize as deserialize_raw,
    serialize as serialize_raw, validate as validate_raw, ComponentSpec, ExplicitExport,
    ImportBinding, PlanV1, SecretBinding,
};
#[cfg(target_arch = "wasm32")]
pub use component::types::{
    Capability, CapabilityLevel, DeterminismMode, Digest, Error, ErrorCode, LinkageMode, Policy,
    ResourceLimits,
};

// -----------------------------------------------------------------
// Ergonomic wrappers over the raw `_raw` bindings.
//
// The `_raw` re-exports above give consumers direct access to the
// wit-bindgen surface (useful for advanced cases and for parity
// with the WIT contract). The wrappers below sit on top so the
// common paths — build a plan, compose it, pull the artifact
// bytes — read like idiomatic Rust rather than WIT dispatch.
// -----------------------------------------------------------------

/// Compose the plan into a single sealed component and return
/// its digest + size + emit-key.
///
/// Delegates to `sys:compose/emit.compose` — the host's
/// satisfier resolves component blobs from its own store
/// (typically `wasmos-artifact-cache`) keyed by the digests
/// carried in `plan.components[i].digest`.
///
/// # Errors
///
/// Any [`ErrorCode`] the host returns propagates verbatim;
/// [`ErrorCode::EmitMissingBlob`] and [`ErrorCode::EmitInvalidDigest`]
/// are the common failure modes when a component's declared
/// digest is not resolvable in the host's store.
#[cfg(target_arch = "wasm32")]
pub fn compose(plan: &PlanV1) -> Result<CompositionResult, Error> {
    compose_raw(plan)
}

/// Retrieve the composed artifact bytes by digest — usually the
/// digest returned from a prior [`compose`] call.
///
/// # Errors
///
/// [`ErrorCode::BlobNotFound`] when the host's store has no
/// entry for the digest.
#[cfg(target_arch = "wasm32")]
pub fn get_artifact(digest: &[u8]) -> Result<Vec<u8>, Error> {
    get_artifact_raw(digest)
}

/// Check the host's emit-key cache without triggering a
/// composition. Returns the composed artifact's digest when the
/// cache is hit — a callsite that gets `Some(digest)` back can
/// skip the [`compose`] call and go straight to [`get_artifact`].
#[cfg(target_arch = "wasm32")]
#[must_use]
pub fn check_cache(emit_key: &[u8]) -> Option<Vec<u8>> {
    check_cache_raw(emit_key)
}

/// Compute the canonical SHA-256 digest of a plan — the same
/// value the host uses to key plans in its own cache.
///
/// # Errors
///
/// [`ErrorCode::PlanInvalidSchema`] on shape errors that the
/// host's canonical-CBOR encoder rejects.
#[cfg(target_arch = "wasm32")]
pub fn compute_digest(plan: &PlanV1) -> Result<Vec<u8>, Error> {
    compute_digest_raw(plan)
}

/// Serialize a plan to canonical CBOR bytes.
///
/// # Errors
///
/// [`ErrorCode::PlanInvalidSchema`] on shape errors.
#[cfg(target_arch = "wasm32")]
pub fn serialize(plan: &PlanV1) -> Result<Vec<u8>, Error> {
    serialize_raw(plan)
}

/// Deserialize a plan from canonical CBOR bytes — the inverse
/// of [`serialize`].
///
/// # Errors
///
/// [`ErrorCode::PlanInvalidCbor`] on decoder errors,
/// [`ErrorCode::PlanInvalidSchema`] on shape mismatches.
#[cfg(target_arch = "wasm32")]
pub fn deserialize(bytes: &[u8]) -> Result<PlanV1, Error> {
    deserialize_raw(bytes)
}

/// Validate a plan's structure and graph without composing.
///
/// # Errors
///
/// [`ErrorCode::PlanInvalidGraph`] for unresolved references,
/// [`ErrorCode::PlanCycleDetected`] for provider/consumer cycles.
#[cfg(target_arch = "wasm32")]
pub fn validate(plan: &PlanV1) -> Result<(), Error> {
    validate_raw(plan)
}

/// Build a minimally valid `plan-v1`: one root component with an
/// empty digest, strict determinism, static linkage, no
/// bindings, no secrets, no explicit exports.
///
/// The empty root digest is a placeholder — a real caller
/// overwrites `plan.components[0].digest` with the SHA-256 of a
/// component the host's blob store can resolve.
#[cfg(target_arch = "wasm32")]
#[must_use]
pub fn empty_plan(root: impl Into<String>) -> PlanV1 {
    let root = root.into();
    PlanV1 {
        version: "1".into(),
        root: root.clone(),
        components: vec![ComponentSpec {
            id: root,
            digest: Vec::new(),
            source: None,
        }],
        bindings: Vec::new(),
        secrets: Vec::new(),
        policy: Policy {
            determinism: DeterminismMode::Strict,
            capabilities: Vec::new(),
            tenant: None,
            limits: ResourceLimits {
                cpu_ms: None,
                memory_bytes: None,
                io_ops: None,
            },
        },
        linkage: LinkageMode::Static,
        explicit_exports: Vec::new(),
    }
}

// -----------------------------------------------------------------
// Native-target companion: a doc-only marker so `cargo doc` on
// the workspace surfaces the crate. The wasm-only symbols above
// are `#[cfg]`-invisible on native, so without this the docs
// page for the crate would be entirely empty.
// -----------------------------------------------------------------

/// Native-target marker constant — always equal to the WIT
/// package version this crate wraps.
///
/// Present on both native and wasm builds so a consumer's
/// `cargo check --workspace` can reference the crate without
/// pulling in wit-bindgen. On wasm the ergonomic wrapper API
/// above (`compose`, `empty_plan`, ...) is what consumers
/// actually call.
pub const WIT_PACKAGE_VERSION: &str = "1.0.0";

// -----------------------------------------------------------------
// Native-side sanity tests.
//
// The wit-bindgen-generated symbols are wasm-only, so tests here
// can only exercise the crate's outer shape (constants + the WIT
// file layout). The point of these is drift detection: the
// crate-local `wit/deps/sys-compose/` copy MUST stay identical to
// the outer workspace's `wit/deps/sys-compose/` — a divergence
// (e.g. someone adds a field to `plan.wit` and forgets to update
// the copy here) would produce a wit-bindgen expansion whose ABI
// silently disagrees with the host runtime. Cheap `cargo test -p
// wasmos-compose-guest` guard.
// -----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    #[test]
    fn wit_package_version_matches_wit_folder() {
        // The one-liner `package.wit` at the top of the crate's
        // WIT dep tree names the version this crate wraps — keep
        // it in sync with the `WIT_PACKAGE_VERSION` constant so
        // downstream code that gates on the constant sees the
        // real ABI version.
        let package_wit = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("wit")
            .join("deps")
            .join("sys-compose")
            .join("package.wit");
        let text = fs::read_to_string(&package_wit).expect("read package.wit");
        assert!(
            text.contains(&format!("@{}", super::WIT_PACKAGE_VERSION)),
            "package.wit ({}) does not contain the declared \
             WIT_PACKAGE_VERSION (@{}) — the two must stay in \
             sync; text was:\n{text}",
            package_wit.display(),
            super::WIT_PACKAGE_VERSION,
        );
    }

    #[test]
    fn crate_local_sys_compose_matches_workspace_copy() {
        // Drift guard: the crate-local `wit/deps/sys-compose/`
        // copy MUST match the outer workspace's canonical copy
        // at `../../wit/deps/sys-compose/`. If someone edits
        // the outer one without mirroring, the wit-bindgen
        // expansion here silently forks and the composed
        // component's import ABI diverges from the host's.
        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("wit")
            .join("deps")
            .join("sys-compose");
        let workspace_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("wit")
            .join("deps")
            .join("sys-compose");

        let read_dir_sorted = |dir: &Path| -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(dir)
                .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".wit"))
                .collect();
            names.sort();
            names
        };

        let crate_files = read_dir_sorted(&crate_dir);
        let workspace_files = read_dir_sorted(&workspace_dir);
        assert_eq!(
            crate_files,
            workspace_files,
            "sys-compose WIT file lists differ between crate-local \
             copy ({}) and workspace copy ({}) — mirror any added \
             or removed file",
            crate_dir.display(),
            workspace_dir.display(),
        );

        for name in &crate_files {
            let a = fs::read_to_string(crate_dir.join(name)).unwrap();
            let b = fs::read_to_string(workspace_dir.join(name)).unwrap();
            assert_eq!(
                a,
                b,
                "{name}: crate-local copy ({}) has drifted from \
                 workspace copy ({}) — re-mirror the file",
                crate_dir.display(),
                workspace_dir.display(),
            );
        }
    }
}
