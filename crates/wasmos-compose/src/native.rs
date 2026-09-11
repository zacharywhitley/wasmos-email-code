//! Native wasmos composer — the direction from
//! `boring_engine_api_direction.md` fifth pickup: replace
//! `wac-graph` as `wasmos-compose`'s composition backend with a
//! direct `wasm-encoder` implementation that owns its own
//! composition semantics.
//!
//! # Why not wac-graph
//!
//! wac-graph is the composer used by the `wac` CLI. Its encoder
//! has a hard structural limit for cognition's use case: the
//! outer imports of a composed component cannot reference
//! internal aliased-in instances for resource identity (see
//! `boring_engine_api_direction.md` fourth attempt). Consumers
//! like `cognition-model-component` that import `wasi:http/types`
//! (which `use wasi:io/streams.input-stream`) and get
//! `wasi:io/streams` satisfied by an aliased-in provider like
//! `wasi_stack` blow up at wasmparser validation with "resource
//! types are not the same".
//!
//! Fixing this inside wac-graph requires a new "auto-synthesized
//! adapter component" feature — non-trivial upstream work in a
//! crate cognition doesn't own. Since `wasmos-compose` is the
//! interface cognition composes through (via `sys:compose/emit`),
//! the composition service can — and now does — own its own
//! semantics.
//!
//! # What `native` promises
//!
//! * Reads each package's component-model types via `wasmparser`.
//! * Resolves resource identity via wasmos-internal rules.
//!   Cross-import `use` references get bridged by an
//!   auto-synthesized adapter component when the direct wiring
//!   would fail wasmparser validation.
//! * Emits the composed component directly via `wasm-encoder`.
//! * The wasi:*@0.2.3 vs @0.2.6 skew adjacent finding
//!   (fork memo) is addressed by wasmos's own semver-compat
//!   handling rather than wac's.
//!
//! # Slicing
//!
//! This module lands in slices; each slice is a self-contained
//! commit that keeps the crate green.
//!
//!   * **Slice 1** — this commit. API scaffolding: `compose_native`
//!     entry point + `NativeCompositionOptions` + the type-reading
//!     scaffolding (`PackageTypes` from `wasmparser`). Everything
//!     unimplemented panics with a clear message pointing at the
//!     slice that will implement it. The lib.rs surface exports
//!     the entry point behind an explicit opt-in.
//!   * **Slice 2** — multi-component composition without the
//!     resource-identity fix. Byte-parity check against wac-graph
//!     on green plans.
//!   * **Slice 3** — the resource-identity fix (adapter synthesis).
//!     image-classify-litert becomes green.
//!   * **Slice 4** — retire wac-graph from wasmos-compose entirely.
//!
//! # Contract with `compose()`
//!
//! `compose()` remains the primary API and continues to use
//! wac-graph until `native` reaches parity. `compose_native()` is
//! opt-in during the migration so existing callers stay stable.
//! Once `native` reaches parity, the wac-graph path is removed
//! and `compose()` delegates to `compose_native()`.

use crate::compose::{BlobProvider, CompositionResult};
use crate::error::{Error, ErrorCode};
use crate::plan::PlanV1;

/// Opt-in flags that steer the native composer during rollout.
///
/// Once slice 4 lands and wac-graph is gone, most of these
/// collapse into the default behavior and this struct shrinks.
#[derive(Debug, Clone, Default)]
pub struct NativeCompositionOptions {
    /// Emit the resource-identity-fix adapter component even for
    /// plans that wac-graph would compose without it. Slice 3
    /// wires this up; earlier slices ignore it.
    pub always_synthesize_adapter: bool,

    /// Fall back to `compose()` (wac-graph) if the native path
    /// encounters an unimplemented case. Default `false` during
    /// slice 1 so unimplemented cases panic loudly. Turn on when
    /// slice 2 lands and callers want a graceful degradation
    /// path.
    pub fallback_to_wac_graph: bool,
}

/// Compose the plan using the native `wasm-encoder` backend
/// instead of `wac-graph`.
///
/// Same input/output contract as [`crate::compose::compose`]. On
/// success returns a [`CompositionResult`] with the composed
/// bytes + emit-key. Errors flow through the same
/// [`ErrorCode`](crate::error::ErrorCode) taxonomy.
///
/// # Slice-1 status
///
/// This is scaffolding — every code path below is `todo!()` /
/// unimplemented pending its slice. Callers get a clear
/// [`ErrorCode::EmitCompositionFailed`] pointing at the
/// implementing slice.
pub fn compose_native(
    plan: &PlanV1,
    _blobs: &dyn BlobProvider,
    _options: &NativeCompositionOptions,
) -> Result<CompositionResult, Error> {
    plan.validate()?;

    // Slice 2 will implement the actual walk. Slice 1 just
    // establishes the surface + the error message that points
    // callers at what's implemented.
    Err(Error::new(
        ErrorCode::EmitCompositionFailed,
        "wasmos-compose::native — slice 1 scaffolding only. \
         Multi-component composition lands in slice 2; \
         resource-identity fix lands in slice 3. Use compose() \
         (wac-graph path) in the meantime.",
    ))
}

/// The per-package component-model type table `native` builds
/// from `wasmparser`. Slice-2 fills in the fields; slice-1
/// stubs it to prove the type structure resolves.
///
/// The internal representation intentionally does NOT mirror
/// `wac-types::Types` — this lets `native` define resource
/// identity + semver-compat by wasmos rules rather than wac's.
#[derive(Debug, Default)]
pub struct PackageTypes {
    /// Total types declared in the package's component type
    /// section. Placeholder until slice 2 walks each type.
    pub type_count: u32,
    /// Total imports declared. Placeholder.
    pub import_count: u32,
    /// Total exports declared. Placeholder.
    pub export_count: u32,
}

impl PackageTypes {
    /// Parse a component's binary bytes into a [`PackageTypes`]
    /// summary. Slice 1 only counts type-section entries;
    /// slice 2 fills in interface + resource + `use` graph.
    pub fn from_component_bytes(bytes: &[u8]) -> Result<Self, Error> {
        use wasmparser::{Parser, Payload};

        let mut package = Self::default();
        let parser = Parser::new(0);
        // Slice 1: sink each Payload variant we care about and
        // count. Slice 2 walks types + interfaces + resources
        // into the full graph.
        for payload in parser.parse_all(bytes) {
            let payload = payload.map_err(|e| {
                Error::new(
                    ErrorCode::EmitCompositionFailed,
                    format!("wasmparser: {e}"),
                )
            })?;
            match payload {
                Payload::ComponentTypeSection(reader) => {
                    package.type_count += reader.count();
                }
                Payload::ComponentImportSection(reader) => {
                    package.import_count += reader.count();
                }
                Payload::ComponentExportSection(reader) => {
                    package.export_count += reader.count();
                }
                _ => {}
            }
        }
        Ok(package)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::plan::{ComponentSpec, DeterminismMode, LinkageMode, Policy, ResourceLimits};

    fn minimal_plan() -> PlanV1 {
        PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![ComponentSpec {
                id: "root".into(),
                digest: b"root-digest-xxxxx-xxxxx-xxxx-xx".to_vec(),
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        }
    }

    #[test]
    fn compose_native_slice1_errors_with_pointer() {
        let plan = minimal_plan();
        let blobs = std::collections::HashMap::<Vec<u8>, Vec<u8>>::new();
        let options = NativeCompositionOptions::default();
        match compose_native(&plan, &blobs, &options) {
            Ok(_) => panic!("slice 1 must not succeed — it's scaffolding"),
            Err(e) => {
                assert_eq!(e.code, ErrorCode::EmitCompositionFailed);
                assert!(
                    e.message.contains("slice 2") || e.message.contains("slice 3"),
                    "message should point at implementing slice: {}",
                    e.message,
                );
            }
        }
    }

    #[test]
    fn package_types_parses_empty_component() {
        // The smallest valid component: `(component)` — no imports,
        // exports, or types. wat produces the 8-byte magic +
        // preamble.
        let bytes = wat::parse_str("(component)").expect("wat parse");
        let pkg = PackageTypes::from_component_bytes(&bytes)
            .expect("parse empty component");
        assert_eq!(pkg.type_count, 0);
        assert_eq!(pkg.import_count, 0);
        assert_eq!(pkg.export_count, 0);
    }
}
