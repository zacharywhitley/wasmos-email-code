//! Static-linkage composer wrapping `wac-graph` as a library.
//!
//! # Wiring loop
//!
//! For a plan whose [`LinkageMode::Static`](crate::LinkageMode) is
//! selected:
//!
//! 1. Every [`ComponentSpec`](crate::ComponentSpec) is fetched
//!    from the caller's [`BlobProvider`], its digest verified,
//!    and its bytes parsed into a `wac_types::Package`.
//! 2. Every component that participates in the graph — the root,
//!    every binding's consumer, and every binding's provider —
//!    is instantiated in the composition graph.
//! 3. For each [`ImportBinding`](crate::ImportBinding), the
//!    provider instance's export is aliased and set as the
//!    argument on the consumer instance's matching import.
//! 4. For each [`ExplicitExport`](crate::ExplicitExport), the
//!    named instance's export is aliased and surfaced at the
//!    outer world.
//! 5. `graph.encode(EncodeOptions::default())` emits the sealed
//!    composed component bytes.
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
//! `ImportBinding::rename` maps onto wac-graph's interface-name
//! override at wiring time. When `Some(target)`, the composer
//! matches the provider's export named `export_name` against
//! the consumer's import named `target`. When `None`, the
//! composer matches names verbatim (both the import and the
//! export are named `import_name` / `export_name` respectively;
//! the plan expresses the plug's canonical export name in
//! `export_name` and the socket's import name in `import_name`).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::hash::BuildHasher;

use sha2::{Digest as _, Sha256};
use crate::emit_key::derive_emit_key;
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
///   (deferred to §S3), or wac-graph refused the layout.
/// - [`ErrorCode::EmitMissingBlob`] — the caller's `BlobProvider`
///   returned `None` for a component the plan names.
/// - [`ErrorCode::EmitInvalidDigest`] — a returned blob's bytes
///   do not hash to the plan's declared digest.
/// - [`ErrorCode::EmitLinkError`] — wac-graph encoded the
///   graph but the encoder returned an error.
///
/// # Panics
///
/// Panics if wac-graph reports the just-registered root package
/// is not present in its own package table — an invariant
/// violation, never surfaced during normal operation.
#[allow(clippy::too_many_lines)] // The wiring loop is a single
                                 // sequence with no natural split — every step depends on
                                 // state built by the previous one. Splitting into helpers
                                 // would move borrow-checker friction around without making
                                 // the flow easier to read.
pub fn compose(plan: &PlanV1, blobs: &dyn BlobProvider) -> Result<CompositionResult, Error> {
    plan.validate()?;

    if plan.linkage == LinkageMode::Runtime {
        return Err(Error::new(
            ErrorCode::EmitCompositionFailed,
            "runtime linkage requires the compose:dynlink bridge (ADR-0030 §S3) — \
             MVP composer supports LinkageMode::Static only",
        ));
    }

    // Slice 5 (pass 5 rollout) — the wasm-encoder-based v2 composer
    // now runs FIRST. It carries the same slice-2b + slice-3 gates
    // as v1 (see `check_unsatisfied_imports` in native.rs), so it
    // marks the same plans as fallback candidates that v1 does.
    //
    // Fallback chain: v2 → v1 → wac-graph. v1 stays in the chain as
    // a defensive-in-depth layer: v2 uses low-level Component +
    // RawSection emission while v1 uses ComponentBuilder, so
    // divergent implementation paths give a second read on emit-
    // path bugs before the plan falls all the way through to
    // wac-graph. When v1 also becomes redundant (v2 has run
    // green in production long enough), retire this middle step;
    // when v2 covers every gap v1 defers to wac-graph on
    // (pass 4 outer-import emission), retire wac-graph entirely.
    match crate::native::compose_native_v2(plan, blobs) {
        Ok(result) => {
            if std::env::var_os("WASMOS_COMPOSE_TRACE").is_some() {
                eprintln!("wasmos-compose: v2 composed plan {:?}", plan.root);
            }
            return Ok(result);
        }
        Err(e) if native_can_fallback(&e) => {
            if std::env::var_os("WASMOS_COMPOSE_TRACE").is_some() {
                eprintln!(
                    "wasmos-compose: v2 gap for plan {:?} — {}",
                    plan.root,
                    e.message.lines().next().unwrap_or("")
                );
            }
        }
        Err(e) => return Err(e),
    }

    // Slice-4 retirement: v1 (`compose_native`) is now the last
    // fallback.  Wac-graph has been retired from wasmos-compose
    // (2026-09-14, after slice-10's cross-source alias remap +
    // cognition-model-component-no-http unblocked the last known
    // wac-graph consumer, image-classify-litert).  A v1 error
    // surfaces directly — no more fallbacks exist.
    let native_opts = crate::native::NativeCompositionOptions {
        always_synthesize_adapter: false,
        fallback_to_wac_graph: false,
    };
    match crate::native::compose_native(plan, blobs, &native_opts) {
        Ok(result) => {
            if std::env::var_os("WASMOS_COMPOSE_TRACE").is_some() {
                eprintln!("wasmos-compose: v1 composed plan {:?}", plan.root);
            }
            Ok(result)
        }
        Err(e) => {
            if std::env::var_os("WASMOS_COMPOSE_TRACE").is_some() {
                eprintln!(
                    "wasmos-compose: v1 error for plan {:?} — {}",
                    plan.root,
                    e.message.lines().next().unwrap_or("")
                );
            }
            Err(e)
        }
    }
}

/// Slice-4 migration seam — does the native-composer error signal
/// "the plan hit a native-side unsupported case, retry with
/// wac-graph"?
///
/// Native errors that are TRULY fatal (missing blob, digest
/// mismatch, use-transitive plug conflict) bubble up unchanged;
/// only wiring-shape gaps that native doesn't yet cover
/// (nested provider bindings, arbitrary type reconstruction for
/// outer imports) trigger the fallback.
fn native_can_fallback(err: &Error) -> bool {
    if err.code != ErrorCode::EmitCompositionFailed {
        // Fatal categories (missing blob / bad digest / bad plan)
        // are the same across composers — never retry.
        return false;
    }
    // Native's own "not-yet-implemented" markers. Kept in sync
    // with native.rs slicing messages.
    //
    // NOT included: `slice 3` markers. A slice-3 conflict is a
    // REAL preserve-open refusal — the plan is unsafe to compose
    // regardless of composer. Falling back to wac-graph on a
    // slice-3 error re-triggers the exact wasmparser trap slice
    // 3 was catching.
    const NATIVE_GAP_MARKERS: &[&str] = &["nested provider bindings", "slice 2b"];
    let msg = &err.message;
    NATIVE_GAP_MARKERS.iter().any(|m| msg.contains(m))
}

fn verify_digest(bytes: &[u8], expected: &[u8]) -> Result<(), Vec<u8>> {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let got = hasher.finalize().to_vec();
    if got == expected {
        Ok(())
    } else {
        Err(got)
    }
}

fn hex_short(bytes: &[u8]) -> String {
    let mut s = String::new();
    for b in bytes.iter().take(6) {
        // `write!` into a String is infallible; the discarded
        // result silences clippy::format_push_string without
        // introducing an unwrap.
        let _ = write!(s, "{b:02x}");
    }
    if bytes.len() > 6 {
        s.push_str("...");
    }
    s
}

#[cfg(any(test, doc))]
#[doc(hidden)]
#[must_use]
pub fn __sha256(bytes: &[u8]) -> Vec<u8> {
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
        // wac-graph is not fully deterministic-encoding
        // normalized upstream, so equal bytes across calls is
        // aspirational rather than guaranteed by the API. What
        // MUST match is the emit-key — that's derived over the
        // inputs, not the output.
        assert_eq!(a.emit_key, b.emit_key);
        // In practice today the output bytes match — track the
        // property so a regression to non-determinism is visible.
        assert_eq!(a.bytes, b.bytes, "wac-graph output should be deterministic");
    }

    #[test]
    fn compose_validates_before_touching_wac_graph() {
        // A plan whose root doesn't appear in components must
        // fail with the plan-validation error, not a
        // wac-graph-level "missing package" error. This
        // guards the fail-fast contract.
        let (mut plan, blobs) = plan_with_one_root();
        plan.root = "ghost".into();
        let err = compose(&plan, &blobs).unwrap_err();
        assert_eq!(err.code, ErrorCode::PlanInvalidSchema);
    }

    #[test]
    fn slice4_delegates_to_native_for_supported_plans() {
        // Single-root empty-component plan is inside native's
        // slice-2 support envelope. compose() should return the
        // native output, not fall through to wac-graph. We can't
        // observe which composer ran directly, but native's
        // output byte digest is different from wac-graph's (they
        // encode empty components with slightly different
        // section ordering). The invariant we CAN test: compose()
        // succeeds AND produces a valid component. Regression on
        // that means slice-4 delegation broke and either
        // (a) native errored where wac-graph would have succeeded,
        // (b) the fallback rescue got tighter than intended.
        let (plan, blobs) = plan_with_one_root();
        let result = compose(&plan, &blobs).expect("compose should succeed on empty root");
        assert!(
            wasmparser::Parser::is_component(&result.bytes),
            "output should be a valid component"
        );
    }

    #[test]
    fn slice4_native_can_fallback_recognizes_only_gap_markers() {
        // "nested provider bindings" is a native gap — fallback OK.
        let gap = Error::new(
            ErrorCode::EmitCompositionFailed,
            "nested provider bindings (a plug is itself a consumer) \
             deferred to slice 2b",
        );
        assert!(native_can_fallback(&gap));

        // "slice 3" markers are REAL preserve-open refusals —
        // MUST NOT fall back. Falling back re-triggers the exact
        // wasmparser trap slice 3 catches.
        let slice3_refusal = Error::new(
            ErrorCode::EmitCompositionFailed,
            "native composer detected `use`-transitive plug conflicts \
             (slice 3 preserve-open detection). ...",
        );
        assert!(!native_can_fallback(&slice3_refusal));

        let real_error = Error::new(
            ErrorCode::EmitCompositionFailed,
            "some other real error unrelated to native slicing",
        );
        assert!(!native_can_fallback(&real_error));

        let non_gap_code = Error::new(
            ErrorCode::EmitMissingBlob,
            "carries a slice 2b marker but the code is fatal",
        );
        assert!(!native_can_fallback(&non_gap_code));
    }
}
