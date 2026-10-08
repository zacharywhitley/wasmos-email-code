//! Static-linkage composer over the native `wasm-encoder` backend.
//!
//! # Wiring loop
//!
//! For a plan whose [`LinkageMode::Static`](crate::LinkageMode) is
//! selected, `compose()` delegates to
//! [`compose_native_v2`](crate::native::compose_native_v2). v2 is
//! the only composer path: it fetches each blob, digest-verifies
//! it, embeds each participating component as a subcomponent, wires
//! bindings via `Alias::InstanceExport` + `ComponentInstanceSection`,
//! and surfaces root + explicit exports at the outer world. Unlifted
//! outer imports on participating components ride through v2's
//! pass-4 outer-import wrapper (single-root and multi-source cases).
//!
//! # Runtime linkage
//!
//! [`LinkageMode::Runtime`](crate::LinkageMode) is refused at
//! this stage — the `compose:dynlink` bridge (ADR-0030 §S3) is a
//! separate rollout slice. Callers get an
//! [`ErrorCode::EmitCompositionFailed`] with a message pointing at
//! the follow-up ADR.
//!
//! # Rename semantics
//!
//! `ImportBinding::rename` maps onto the composer's interface-name
//! override at wiring time. When `Some(target)`, the composer
//! matches the provider's export named `export_name` against
//! the consumer's import named `target`. When `None`, the
//! composer matches names verbatim (both the import and the
//! export are named `import_name` / `export_name` respectively;
//! the plan expresses the plug's canonical export name in
//! `export_name` and the socket's import name in `import_name`).

use std::collections::HashMap;
use std::hash::BuildHasher;

use crate::error::{Error, ErrorCode};
use crate::plan::{LinkageMode, PlanV1};

/// Caller-supplied lookup: given a component's declared digest,
/// return its bytes. The composer verifies the returned bytes
/// hash back to `digest` before parsing; a mismatch produces
/// [`ErrorCode::EmitInvalidDigest`].
pub trait BlobProvider {
    /// Return the bytes of the blob identified by `digest`, or
    /// `None` if the blob is not available. `None` is fatal for
    /// the compose call — the composer cannot succeed without
    /// every component present.
    fn get(&self, digest: &[u8]) -> Option<Vec<u8>>;
}

impl<S: BuildHasher> BlobProvider for HashMap<Vec<u8>, Vec<u8>, S> {
    fn get(&self, digest: &[u8]) -> Option<Vec<u8>> {
        self.get(digest).cloned()
    }
}

impl<F> BlobProvider for F
where
    F: Fn(&[u8]) -> Option<Vec<u8>>,
{
    fn get(&self, digest: &[u8]) -> Option<Vec<u8>> {
        self(digest)
    }
}

/// Rust mirror of `emit.wit::composition-result`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositionResult {
    /// SHA-256 of the composed component bytes.
    pub digest: Vec<u8>,
    /// Size of the composed component in bytes.
    pub size: u64,
    /// Cache key derived from the plan+inputs — see
    /// [`derive_emit_key`].
    pub emit_key: Vec<u8>,
    /// Composed component bytes. Not on the WIT record (the WIT
    /// splits `compose` from `get-artifact` so bytes are addressed
    /// out-of-band by digest), but included here because the native
    /// Rust API is simpler when the caller can pipe bytes onward
    /// without a second round-trip through a blob store.
    pub bytes: Vec<u8>,
    /// Inspection report from the post-compose optimizer hook.
    /// `None` when the hook didn't run (env var unset or optimizer
    /// failed its monotone-safety check); `Some(_)` otherwise. The
    /// `rejected` list is the signal for a developer asking "did my
    /// hot-path WIT boundary get elided?" — a rejection entry
    /// names the specific pass + guard that stopped the composer.
    pub report: Option<crate::optimize::OptimizeReport>,
}

/// Compose the plan into a single sealed component.
///
/// See the module docs for the wiring semantics and the
/// [`ErrorCode`] variants surfaced.
///
/// # Errors
///
/// - [`ErrorCode::PlanInvalidSchema`] / `PlanInvalidGraph` /
///   `PlanCycleDetected` — the plan fails [`PlanV1::validate`].
/// - [`ErrorCode::EmitCompositionFailed`] — `LinkageMode::Runtime`
///   (deferred to §S3), or the composer refused the layout.
/// - [`ErrorCode::EmitMissingBlob`] — the caller's `BlobProvider`
///   returned `None` for a component the plan names.
/// - [`ErrorCode::EmitInvalidDigest`] — a returned blob's bytes
///   do not hash to the plan's declared digest.
/// - [`ErrorCode::EmitLinkError`] — the composer encoded the
///   graph but the encoder returned an error.
pub fn compose(plan: &PlanV1, blobs: &dyn BlobProvider) -> Result<CompositionResult, Error> {
    plan.validate()?;

    if plan.linkage == LinkageMode::Runtime {
        return Err(Error::new(
            ErrorCode::EmitCompositionFailed,
            "runtime linkage requires the compose:dynlink bridge (ADR-0030 §S3) — \
             MVP composer supports LinkageMode::Static only",
        ));
    }

    // Native v2 is the only composer path.  The v1 ComponentBuilder-
    // based composer and the wac-graph fallback have both been
    // retired (2026-09-14): v2 handles every production plan across
    // the 4 image-classify plans + xet-wasm's cognitionc lib tests +
    // this crate's own suite, and neither of the retired paths added
    // coverage v2 does not already provide.
    let mut result = crate::native::compose_native_v2(plan, blobs);
    if std::env::var_os("WASMOS_COMPOSE_TRACE").is_some() {
        match &result {
            Ok(_) => eprintln!("wasmos-compose: v2 composed plan {:?}", plan.root),
            Err(e) => eprintln!(
                "wasmos-compose: v2 error for plan {:?} — {}",
                plan.root,
                e.message.lines().next().unwrap_or("")
            ),
        }
    }

    // Post-compose optimizer hook. Reads `WASMOS_COMPOSE_OPTIMIZE`
    // dynamically every call so the composer can be flipped on and
    // off without rebuilding. No-op when unset or when the pipeline
    // fails — the input bytes pass through monotonically.
    //
    // On an active run:
    //   - `comp.bytes` becomes the optimized bytes (monotone size).
    //   - `comp.digest` + `.size` recomputed against them.
    //   - `comp.report` carries the applied/rejected/info remark log
    //     so callers can introspect which boundaries got fused and
    //     which specifically did not (the "my hot path still pays
    //     cost" signal).
    //   - `WASMOS_COMPOSE_TRACE=1` renders the report on stderr.
    //   - `WASMOS_COMPOSE_REPORT=<path>` writes JSON to that path.
    if let Ok(ref mut comp) = result {
        if let Some(spec) = crate::optimize::parse_optimize_env() {
            let outcome =
                crate::optimize::apply_with_report(std::mem::take(&mut comp.bytes), spec);
            if let Some(ref report) = outcome.report {
                if std::env::var_os("WASMOS_COMPOSE_TRACE").is_some() {
                    eprint!("{}", report.render());
                }
                if let Ok(path) = std::env::var("WASMOS_COMPOSE_REPORT") {
                    let json = report.to_json_pretty();
                    if let Err(e) = std::fs::write(&path, json) {
                        eprintln!(
                            "wasmos-compose: WASMOS_COMPOSE_REPORT write to {path} failed: {e}"
                        );
                    }
                }
            }
            use sha2::{Digest, Sha256};
            comp.digest = Sha256::digest(&outcome.bytes).to_vec();
            comp.size = outcome.bytes.len() as u64;
            comp.bytes = outcome.bytes;
            comp.report = outcome.report;
        }
    }

    result
}

#[cfg(any(test, doc))]
#[doc(hidden)]
#[must_use]
pub fn __sha256(bytes: &[u8]) -> Vec<u8> {
    use sha2::{Digest as _, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{ComponentSpec, DeterminismMode, Policy, ResourceLimits};

    fn empty_component_bytes() -> Vec<u8> {
        // A minimally valid empty component-model component in
        // text form. `wat::parse_str` accepts the component-model
        // grammar and produces the equivalent binary encoding.
        // This test doesn't exercise cross-component wiring —
        // that's covered by the S1 fixture module — it just
        // proves the compose pipeline runs against a valid
        // component.
        wat::parse_str("(component)").expect("valid component wat")
    }

    fn plan_with_one_root() -> (PlanV1, HashMap<Vec<u8>, Vec<u8>>) {
        let bytes = empty_component_bytes();
        let digest = __sha256(&bytes);
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![ComponentSpec {
                id: "root".into(),
                digest: digest.clone(),
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Strict,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        blobs.insert(digest, bytes);
        (plan, blobs)
    }

    #[test]
    fn compose_produces_a_component_for_a_single_root_plan() {
        let (plan, blobs) = plan_with_one_root();
        let result = compose(&plan, &blobs).unwrap();
        // Emit a component with a valid preamble.
        assert!(
            result.bytes.len() >= 8,
            "composed bytes {} too short",
            result.bytes.len()
        );
        assert_eq!(result.size, result.bytes.len() as u64);
        assert_eq!(result.digest.len(), 32);
        assert_eq!(result.emit_key.len(), 32);
        // Component preamble is 8 bytes: 4 magic + 4
        // version+layer bytes. wasmparser's classifier confirms
        // the encoding is a component (not a core module).
        assert!(
            wasmparser::Parser::is_component(&result.bytes),
            "compose emitted something that isn't a component-model component",
        );
    }

    #[test]
    fn compose_rejects_runtime_linkage() {
        let (mut plan, blobs) = plan_with_one_root();
        plan.linkage = LinkageMode::Runtime;
        let err = compose(&plan, &blobs).unwrap_err();
        assert_eq!(err.code, ErrorCode::EmitCompositionFailed);
        assert!(
            err.message.contains("compose:dynlink"),
            "runtime-linkage error should point at the dynlink bridge",
        );
    }

    #[test]
    fn compose_rejects_missing_blob() {
        let (plan, mut blobs) = plan_with_one_root();
        // Empty the store so the provider returns None for
        // everything.
        blobs.clear();
        let err = compose(&plan, &blobs).unwrap_err();
        assert_eq!(err.code, ErrorCode::EmitMissingBlob);
    }

    #[test]
    fn compose_rejects_digest_mismatch() {
        let (mut plan, blobs) = plan_with_one_root();
        // Corrupt the plan's declared digest so the provided
        // bytes no longer hash to it.
        plan.components[0].digest[0] ^= 0xFF;
        // But keep the corrupted digest available in the blobs
        // map so the missing-blob check passes and the digest
        // check is what fires.
        let mut blobs2: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        blobs2.insert(
            plan.components[0].digest.clone(),
            blobs.values().next().unwrap().clone(),
        );
        let err = compose(&plan, &blobs2).unwrap_err();
        assert_eq!(err.code, ErrorCode::EmitInvalidDigest);
    }

    #[test]
    fn compose_result_digest_is_deterministic_for_the_same_plan() {
        let (plan, blobs) = plan_with_one_root();
        let a = compose(&plan, &blobs).unwrap();
        let b = compose(&plan, &blobs).unwrap();
        // The emit-key is derived from the plan inputs, not the
        // output, and MUST match across calls.
        assert_eq!(a.emit_key, b.emit_key);
        // In practice the output bytes match — track the property
        // so a regression to non-determinism is visible.
        assert_eq!(
            a.bytes, b.bytes,
            "compose output should be deterministic across calls",
        );
    }

    #[test]
    fn compose_validates_plan_before_delegating_to_native() {
        // A plan whose root doesn't appear in components must
        // fail with the plan-validation error, not a
        // composer-level "missing package" error. This guards the
        // fail-fast contract.
        let (mut plan, blobs) = plan_with_one_root();
        plan.root = "ghost".into();
        let err = compose(&plan, &blobs).unwrap_err();
        assert_eq!(err.code, ErrorCode::PlanInvalidSchema);
    }

    #[test]
    fn compose_delegates_to_native_v2_for_supported_plans() {
        // Single-root empty-component plan is inside v2's support
        // envelope.  compose() must return the v2 output and never
        // surface a fallback-shaped error — the wac-graph fallback
        // and the v1 middle layer have both been retired.
        let (plan, blobs) = plan_with_one_root();
        let result = compose(&plan, &blobs).expect("compose should succeed on empty root");
        assert!(
            wasmparser::Parser::is_component(&result.bytes),
            "output should be a valid component"
        );
    }
}
