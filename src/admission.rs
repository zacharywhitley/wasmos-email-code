//! Admission-controller loader.
//!
//! Loads a WebAssembly component that exports
//! `wasmos:admission/control@0.1.0` (typically FortuneCookie's
//! `fc-admission.wasm`; the reference `guest-demo-admission` also
//! fits this shape) and invokes its `admit` function on behalf of the
//! wasmos runtime before workload instantiation.
//!
//! Design context: `docs/adr/ADR-0002-fc-admission-integration.md`
//! § Concrete integration § wasmos-side call site. This module
//! implements the host side of the two imports fc-admission needs —
//! `fortunecookie:admission-config/config` (trust-config supply) and
//! `host:artifact-fetch/fetch` (workload-token byte resolution) — and
//! exposes a small [`AdmissionController`] API the workload-
//! instantiation path calls before letting a workload run.
//!
//! The fortunecookie:admission-config import ties this module to
//! FortuneCookie's specific admission-controller shape. A different
//! admission controller with a different config surface would need
//! its own loader (or a config-shape-parametric variant of this one).
//! MVP scope: FortuneCookie only.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};

// Bindgen for the fc-admission world. Same WIT tree the
// fc-admission-component crate builds against; here we implement the
// HOST side of every import.
mod bindings {
    wasmtime::component::bindgen!({
        world: "fc-admission",
        // Assemble the world locally from vendored deps. path points
        // at a wit dir containing only the world declaration; deps
        // come from wit/deps/*.
        path: "wit/admission-world",
        imports: { default: trappable },
    });
}

pub use bindings::exports::wasmos::admission::control::Decision;
pub use bindings::exports::wasmos::admission::control::WorkloadRequest;
pub use bindings::fortunecookie::admission_config::config::{
    Error as CfgError, ErrorCategory as CfgErrorCategory, TrustConfig, TrustedSigner,
};
pub use bindings::tegmentum::common::errors::{
    Error as CommonError, ErrorCategory as CommonErrorCategory,
};
pub use bindings::wasmos::runtime::types::Capability;
pub use bindings::FcAdmission;

// ─── ArtifactSource — pluggable byte resolver ─────────────────────────────

/// A source for fetching content-addressed artifacts by digest —
/// backing the `host:artifact-fetch/fetch` guest import. Deployments
/// wire this against whatever cache/registry/HTTP source they use.
///
/// Contract: `fetch` MUST verify that the returned bytes hash to the
/// requested digest before returning. A guest that receives silently-
/// substituted bytes is a trust-boundary violation.
pub trait ArtifactSource: Send + Sync + 'static {
    fn fetch(&self, digest: &str) -> Result<Vec<u8>, ArtifactError>;
}

/// Failure surface for [`ArtifactSource::fetch`]. Mirrors the
/// `tegmentum:common/errors` taxonomy so the mapping into the guest-
/// facing `Error` is a straight case-copy.
#[derive(Debug, Clone)]
pub enum ArtifactError {
    NotFound(String),
    InvalidArgument(String),
    ResourceExhausted(String),
    Io(String),
    Internal(String),
}

impl ArtifactError {
    fn to_common(&self) -> CommonError {
        let (category, message) = match self {
            Self::NotFound(m) => (CommonErrorCategory::NotFound, m.clone()),
            Self::InvalidArgument(m) => (CommonErrorCategory::InvalidArgument, m.clone()),
            Self::ResourceExhausted(m) => (CommonErrorCategory::ResourceExhausted, m.clone()),
            Self::Io(m) => (CommonErrorCategory::Io, m.clone()),
            Self::Internal(m) => (CommonErrorCategory::Internal, m.clone()),
        };
        CommonError { category, message }
    }
}

/// In-memory [`ArtifactSource`] implementation — a fixed digest ->
/// bytes map. Handy for tests + config-defined trust anchors that
/// bundle a small pinned artifact set. Real deployments plug in a
/// filesystem cache or an OCI-backed resolver.
#[derive(Debug, Default, Clone)]
pub struct InMemoryArtifactSource {
    entries: HashMap<String, Vec<u8>>,
}

impl InMemoryArtifactSource {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(mut self, digest: impl Into<String>, bytes: Vec<u8>) -> Self {
        self.entries.insert(digest.into(), bytes);
        self
    }

    pub fn insert(&mut self, digest: impl Into<String>, bytes: Vec<u8>) {
        self.entries.insert(digest.into(), bytes);
    }
}

impl ArtifactSource for InMemoryArtifactSource {
    fn fetch(&self, digest: &str) -> Result<Vec<u8>, ArtifactError> {
        self.entries
            .get(digest)
            .cloned()
            .ok_or_else(|| ArtifactError::NotFound(format!("no artifact for `{}`", digest)))
    }
}

// ─── AdmissionState — Store-attached host state ───────────────────────────

/// Per-invocation state the wasmtime store carries. Assembled once per
/// [`AdmissionController::admit`] call — the store lifetime is one
/// admission decision.
pub struct AdmissionState {
    trust_config: Arc<TrustConfig>,
    artifacts: Arc<dyn ArtifactSource>,
    #[allow(dead_code)]
    resource_table: ResourceTable,
}

impl AdmissionState {
    fn new(trust_config: Arc<TrustConfig>, artifacts: Arc<dyn ArtifactSource>) -> Self {
        Self {
            trust_config,
            artifacts,
            resource_table: ResourceTable::new(),
        }
    }
}

impl bindings::fortunecookie::admission_config::config::Host for AdmissionState {
    fn get_trust_config(&mut self) -> wasmtime::Result<Result<TrustConfig, CfgError>> {
        Ok(Ok((*self.trust_config).clone()))
    }
}

impl bindings::host::artifact_fetch::fetch::Host for AdmissionState {
    fn fetch(
        &mut self,
        digest: wasmtime::component::__internal::String,
    ) -> wasmtime::Result<Result<Vec<u8>, CommonError>> {
        match self.artifacts.fetch(digest.as_str()) {
            Ok(b) => Ok(Ok(b)),
            Err(e) => Ok(Err(e.to_common())),
        }
    }
}

// Marker impls for pure-type imports.
impl bindings::tegmentum::common::errors::Host for AdmissionState {}
impl bindings::wasmos::runtime::types::Host for AdmissionState {}
impl bindings::wasmos::admission::types::Host for AdmissionState {}

// ─── AdmissionController ──────────────────────────────────────────────────

/// A loaded admission-controller component (typically `fc-admission.wasm`)
/// with its wasmtime Engine + Component + Linker preassembled. Load
/// once at startup; `admit()` many times, one Store per call.
pub struct AdmissionController {
    engine: Engine,
    component: Component,
    linker: Linker<AdmissionState>,
    trust_config: Arc<TrustConfig>,
    artifacts: Arc<dyn ArtifactSource>,
}

impl AdmissionController {
    /// Load a `.wasm` admission controller from disk.
    pub fn from_file(
        path: &Path,
        trust_config: TrustConfig,
        artifacts: Arc<dyn ArtifactSource>,
    ) -> anyhow::Result<Self> {
        let mut cfg = Config::new();
        cfg.wasm_component_model(true);
        let engine = Engine::new(&cfg)?;
        let component = Component::from_file(&engine, path)?;
        Self::build(engine, component, trust_config, artifacts)
    }

    /// Load an admission controller from an in-memory byte buffer.
    /// Useful for tests + deployments that stage the controller wasm
    /// in a content-addressed cache.
    pub fn from_bytes(
        bytes: &[u8],
        trust_config: TrustConfig,
        artifacts: Arc<dyn ArtifactSource>,
    ) -> anyhow::Result<Self> {
        let mut cfg = Config::new();
        cfg.wasm_component_model(true);
        let engine = Engine::new(&cfg)?;
        let component = Component::from_binary(&engine, bytes)?;
        Self::build(engine, component, trust_config, artifacts)
    }

    fn build(
        engine: Engine,
        component: Component,
        trust_config: TrustConfig,
        artifacts: Arc<dyn ArtifactSource>,
    ) -> anyhow::Result<Self> {
        let mut linker: Linker<AdmissionState> = Linker::new(&engine);
        FcAdmission::add_to_linker::<_, wasmtime::component::HasSelf<_>>(
            &mut linker,
            |s: &mut AdmissionState| s,
        )?;
        Ok(Self {
            engine,
            component,
            linker,
            trust_config: Arc::new(trust_config),
            artifacts,
        })
    }

    /// Invoke `wasmos:admission/control::admit` with the given
    /// request. Constructs a fresh Store per call (admission
    /// decisions are one-shot; the executor obligation §3
    /// requested-caps freshness rules out sharing state across
    /// requests).
    pub fn admit(&self, request: WorkloadRequest) -> anyhow::Result<Decision> {
        let state = AdmissionState::new(self.trust_config.clone(), self.artifacts.clone());
        let mut store = Store::new(&self.engine, state);
        let inst = FcAdmission::instantiate(&mut store, &self.component, &self.linker)?;
        let decision = inst
            .wasmos_admission_control()
            .call_admit(&mut store, &request)?;
        Ok(decision)
    }

    /// Workload-instantiation convenience — the shape most embedders
    /// want. Runs [`Self::admit`] and enforces the executor
    /// obligations from `wasmos:admission/control.wit`
    /// § Executor obligations §§ 1–2:
    ///
    /// - Cap subsetting (§1): the returned caps SHALL be a subset of
    ///   `requested_caps`. Anything the controller returned that
    ///   isn't in `requested_caps` is dropped.
    /// - Outer bound (§2): the returned caps SHALL also be a subset
    ///   of `outer_bound` (what the OUTER host granted THIS
    ///   embedder). Anything not in `outer_bound` is dropped.
    ///
    /// Returns `Ok(caps)` when admission allowed and the intersection
    /// is non-empty, or the raw `Ok(caps)` when the intersection is
    /// empty (the workload gets zero caps — semantically a valid
    /// outcome for a restrictive policy). Returns `Err(AdmissionRefused)`
    /// on Deny with the reason preserved.
    ///
    /// # Example integration
    ///
    /// ```ignore
    /// // Called from an embedder just before Store::new for a
    /// // workload component:
    /// let final_caps = admission_controller.admit_workload(
    ///     digest.clone(),
    ///     requested_caps.clone(),
    ///     &outer_bound,
    ///     workload_metadata,
    /// )?;
    /// let workload = load_workload(digest);
    /// let instance = runtime.instantiate(&workload, final_caps)?;
    /// ```
    pub fn admit_workload(
        &self,
        digest: String,
        requested_caps: Vec<Capability>,
        outer_bound: &[Capability],
        metadata: Vec<(String, String)>,
    ) -> Result<Vec<Capability>, AdmissionRefused> {
        let request = WorkloadRequest {
            digest: digest.clone(),
            requested_caps: requested_caps.clone(),
            metadata,
        };
        let decision = self.admit(request).map_err(|e| AdmissionRefused {
            digest: digest.clone(),
            reason: format!("admission-controller invocation failed: {}", e),
        })?;
        match decision {
            Decision::Deny(reason) => Err(AdmissionRefused { digest, reason }),
            Decision::Allow(caps) => Ok(intersect_caps(caps, &requested_caps, outer_bound)),
        }
    }
}

/// Enforce the two intersection obligations from
/// `wasmos:admission/control.wit` § Executor obligations §§ 1–2 on
/// an already-decided cap set. Pulled out of
/// [`AdmissionController::admit_workload`] as a pure function so the
/// intersection logic is unit-testable without wasmtime plumbing.
///
/// Compares on `name` only — scope is not part of admission identity
/// today (scope-aware intersection is a follow-up when the wire shape
/// carries structured scope).
pub fn intersect_caps(
    granted: Vec<Capability>,
    requested: &[Capability],
    outer_bound: &[Capability],
) -> Vec<Capability> {
    granted
        .into_iter()
        .filter(|c| requested.iter().any(|r| r.name == c.name))
        .filter(|c| outer_bound.iter().any(|o| o.name == c.name))
        .collect()
}

/// Error surface for [`AdmissionController::admit_workload`]. Carries
/// both the workload digest that was refused and the human-readable
/// deny reason from the admission controller — enough context for an
/// embedder to log and surface to the workload submitter.
#[derive(Debug, Clone)]
pub struct AdmissionRefused {
    pub digest: String,
    pub reason: String,
}

impl std::fmt::Display for AdmissionRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "admission refused for `{}`: {}", self.digest, self.reason)
    }
}

impl std::error::Error for AdmissionRefused {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_memory_artifact_source_returns_stored_bytes() {
        let src = InMemoryArtifactSource::new()
            .with("sha256:aa", vec![1, 2, 3])
            .with("sha256:bb", vec![4, 5, 6]);
        assert_eq!(src.fetch("sha256:aa").unwrap(), vec![1, 2, 3]);
        assert_eq!(src.fetch("sha256:bb").unwrap(), vec![4, 5, 6]);
    }

    #[test]
    fn in_memory_artifact_source_reports_not_found() {
        let src = InMemoryArtifactSource::new();
        match src.fetch("sha256:missing") {
            Err(ArtifactError::NotFound(msg)) => {
                assert!(msg.contains("sha256:missing"));
            }
            other => panic!("expected NotFound, got {:?}", other),
        }
    }

    #[test]
    fn artifact_error_maps_to_common_error() {
        let e = ArtifactError::InvalidArgument("bad digest scheme".into());
        let c = e.to_common();
        assert!(matches!(c.category, CommonErrorCategory::InvalidArgument));
        assert!(c.message.contains("bad digest scheme"));
    }

    fn cap(name: &str) -> Capability {
        Capability {
            name: name.into(),
            scope: None,
        }
    }

    #[test]
    fn intersect_caps_returns_only_names_in_all_three_sets() {
        // granted = {a, b, c}; requested = {a, b}; outer = {b, c}
        // Expected: {b} — the only name present in all three.
        let out = intersect_caps(
            vec![cap("a"), cap("b"), cap("c")],
            &[cap("a"), cap("b")],
            &[cap("b"), cap("c")],
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "b");
    }

    #[test]
    fn intersect_caps_empty_when_requested_disjoint_from_granted() {
        // Executor obligation §1 in action: submitter asked for caps
        // the controller didn't grant → nothing survives.
        let out = intersect_caps(
            vec![cap("a")],
            &[cap("z")],
            &[cap("a"), cap("z")],
        );
        assert!(out.is_empty());
    }

    #[test]
    fn intersect_caps_empty_when_outer_bound_excludes_granted() {
        // Executor obligation §2 in action: the outer host never
        // granted the embedder authority for these caps → nothing
        // survives even though controller and submitter agreed.
        let out = intersect_caps(
            vec![cap("a"), cap("b")],
            &[cap("a"), cap("b")],
            &[cap("c")],
        );
        assert!(out.is_empty());
    }

    #[test]
    fn admission_refused_displays_digest_and_reason() {
        let e = AdmissionRefused {
            digest: "sha256:aa".into(),
            reason: "cookie expired".into(),
        };
        let s = format!("{}", e);
        assert!(s.contains("sha256:aa"));
        assert!(s.contains("cookie expired"));
    }

    #[test]
    fn from_bytes_rejects_non_component_bytes() {
        // Random bytes are not a valid wasm component — Component
        // construction should fail cleanly, not panic.
        let cfg = TrustConfig {
            trusted_signers: vec![],
            policy_digests: vec![],
            max_chain_depth: None,
            clock_skew_seconds: None,
        };
        let artifacts = Arc::new(InMemoryArtifactSource::new());
        let result = AdmissionController::from_bytes(&[0xde, 0xad, 0xbe, 0xef], cfg, artifacts);
        // Any error is acceptable — we just want to prove the
        // constructor propagates rather than panics.
        let err = match result {
            Ok(_) => panic!("expected error on random bytes, got Ok"),
            Err(e) => e,
        };
        assert!(!err.to_string().is_empty());
    }
}
