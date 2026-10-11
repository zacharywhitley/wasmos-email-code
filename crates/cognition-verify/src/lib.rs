//! Test-vector runner for `.cognition` archives.
//!
//! Companion to cognitionc's `verify-vectors` subcommand.
//! cognitionc structurally validates a suite at pack time
//! (unique names, valid capability TRIs, non-empty); this
//! crate ACTUALLY EXECUTES each vector against the archived
//! composed wasm and compares its output to the declared
//! expectation.
//!
//! # Slice split
//!
//! - **8b (this slice)** — architecture: [`VerifyRunner`],
//!   [`CapabilityRunner`] trait, [`MockCapabilityRunner`]
//!   that returns success without actually invoking wasm.
//!   Real wasmtime instantiation lives in the trait's
//!   pending impls (one per capability shape).
//! - **8c** — Per-capability runners: SpeechRunner (dispatches
//!   `tegmentum:ai/speech@0.1.0/synthesize`),
//!   TranscribeRunner, EmbedRunner, TextGenerationRunner.
//!   Each pulls the archived composed wasm through wasmtime +
//!   the capability-specific host imports (host:onnx-runtime,
//!   host:llama-runtime, etc.).
//!
//! # Why a separate crate
//!
//! cognitionc is a build-time tool that stays sync + tokio-
//! free. This crate deliberately pulls in wasmtime (which is
//! chunky) so the packaging tool doesn't inherit that weight
//! just because someone wants to verify vectors on the same
//! machine. Downstream consumers can depend on
//! `cognition-verify` without dragging in cognitionc's wac +
//! reqwest.
//!
//! # Usage sketch
//!
//! ```no_run
//! use cognition_verify::{VerifyRunner, MockCapabilityRunner, RunnerRegistry};
//! use std::path::Path;
//!
//! let mut registry = RunnerRegistry::new();
//! registry.insert("tegmentum:ai/speech@0.1.0", Box::new(MockCapabilityRunner));
//! let runner = VerifyRunner::open(Path::new("piper.cognition.zip"), registry).unwrap();
//! let report = runner.run_all().unwrap();
//! println!("{} passed, {} failed, {} skipped", report.passed, report.failed, report.skipped);
//! ```

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use cognition_manifest::{CmpManifest, VerificationSuite, VerificationVector};
use thiserror::Error;

pub mod capabilities;
pub use capabilities::{
    EmbedRunner, InvocationError, SpeechRunner, TextGenerationRunner,
    TranscribeRunner, WasmtimeCapabilityRunner,
};

/// Result of running one vector.
#[derive(Debug, Clone, PartialEq)]
pub enum VectorOutcome {
    /// Vector's declared expected output matched what the
    /// composed wasm actually produced.
    Passed,
    /// Wasm produced an output that failed the vector's
    /// expected-value comparison. `diff` carries a
    /// human-readable summary.
    Failed { diff: String },
    /// No runner registered for the vector's capability.
    /// Emit as skipped rather than failed so a partial
    /// coverage config still runs the vectors it CAN.
    Skipped { reason: String },
    /// Runner errored mid-run — instantiation failed, wasi
    /// import missing, memory limit hit, etc. Distinct from
    /// Failed because it's a substrate issue rather than a
    /// model-behavior mismatch.
    Errored { error: String },
}

/// One vector's full run record.
#[derive(Debug, Clone)]
pub struct VectorRun {
    pub name: String,
    pub capability: String,
    pub outcome: VectorOutcome,
}

/// Aggregate report from a run of every vector in a suite.
#[derive(Debug, Clone, Default)]
pub struct RunReport {
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub errored: usize,
    pub per_vector: Vec<VectorRun>,
}

impl RunReport {
    /// True when every vector either passed or was skipped —
    /// no failures or errors. The strictness ratchet
    /// (fail-on-skipped, fail-on-any-non-pass) is a caller
    /// decision, so both `is_clean` and per-count access are
    /// public.
    pub fn is_clean(&self) -> bool {
        self.failed == 0 && self.errored == 0
    }
}

/// One capability's execution strategy. Implementations know
/// how to hand a vector's `input` to the composed wasm and
/// project the wasm's output back into a comparable shape.
///
/// The trait deliberately takes a slice of pre-loaded
/// component bytes rather than a wasmtime Component so
/// implementations can lazy-compile / cache as they see fit.
pub trait CapabilityRunner: Send + Sync {
    /// Full capability TRI this runner claims.
    /// The registry dispatches by exact-string match.
    fn capability(&self) -> &str;

    /// Execute the vector. Impls take the vector's input,
    /// call the appropriate WIT verb inside `composed_wasm`,
    /// compare the result to `vector.expected` (honoring
    /// `vector.tolerance` when present), return a
    /// [`VectorOutcome`].
    fn run(
        &self,
        vector: &VerificationVector,
        composed_wasm: &[u8],
    ) -> VectorOutcome;
}

/// Slice-8b mock — returns Passed without touching wasm. Lets
/// the framework's wiring (archive open, suite parse,
/// per-vector dispatch, report aggregation) be exercised end-
/// to-end without per-capability runners existing yet. A
/// downstream test-vector suite that only uses MockRunner
/// verifies the CMP's shape but not its behavior.
pub struct MockCapabilityRunner;

impl CapabilityRunner for MockCapabilityRunner {
    fn capability(&self) -> &str {
        // The mock claims a wildcard-ish capability — a
        // registry can register it under any specific TRI, but
        // capability() returns the sentinel so consumers can
        // spot it in the report + know execution didn't
        // actually happen.
        "mock:cognition-verify/passthrough@0.1.0"
    }

    fn run(&self, _vector: &VerificationVector, _composed_wasm: &[u8]) -> VectorOutcome {
        VectorOutcome::Passed
    }
}

/// Registry of runners keyed by capability TRI. The runner
/// dispatched for a vector is the one whose TRI matches
/// `vector.capability` exactly.
#[derive(Default)]
pub struct RunnerRegistry {
    by_capability: BTreeMap<String, Box<dyn CapabilityRunner>>,
}

impl RunnerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a runner under the given TRI (not necessarily
    /// the same string the runner's `capability()` returns —
    /// the registry key wins). This lets the same runner impl
    /// serve multiple TRI variants without a wrapper.
    pub fn insert(&mut self, tri: impl Into<String>, runner: Box<dyn CapabilityRunner>) {
        self.by_capability.insert(tri.into(), runner);
    }

    pub fn get(&self, tri: &str) -> Option<&dyn CapabilityRunner> {
        self.by_capability.get(tri).map(|b| b.as_ref())
    }

    pub fn is_empty(&self) -> bool {
        self.by_capability.is_empty()
    }
}

/// Errors the runner surface can hit.
#[derive(Debug, Error)]
pub enum VerifyError {
    #[error("reading {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("archive {path:?} does not have a valid zip structure: {source}")]
    ZipRead {
        path: PathBuf,
        #[source]
        source: zip::result::ZipError,
    },

    #[error("archive missing {entry:?} — {reason}")]
    MissingEntry { entry: String, reason: &'static str },

    #[error("parsing archived {entry:?} manifest: {source}")]
    ManifestParse {
        entry: String,
        #[source]
        source: toml::de::Error,
    },

    #[error("parsing verification suite {entry:?}: {source}")]
    SuiteParse {
        entry: String,
        #[source]
        source: toml::de::Error,
    },

    #[error("verification suite failed structural validation: {source}")]
    SuiteInvalid {
        #[source]
        source: cognition_manifest::VerificationSuiteError,
    },
}

/// The top-level entry point. Opens an archive, cracks it
/// open, holds the composed wasm + parsed suite ready to
/// invoke per-vector runners.
pub struct VerifyRunner {
    composed_wasm: Vec<u8>,
    suite: VerificationSuite,
    registry: RunnerRegistry,
}

impl VerifyRunner {
    /// Open a `.cognition` archive at `path`, extract the
    /// composed wasm + verification suite, hand ownership of
    /// both to the runner. Fails if the archive lacks either
    /// (a manifest with no `[verification]` section, or a
    /// suite whose file isn't archived).
    pub fn open(
        path: &Path,
        registry: RunnerRegistry,
    ) -> Result<Self, VerifyError> {
        let bytes = std::fs::read(path).map_err(|e| VerifyError::Io {
            path: path.to_path_buf(),
            source: e,
        })?;
        let cursor = std::io::Cursor::new(bytes);
        let mut zip = zip::ZipArchive::new(cursor).map_err(|e| VerifyError::ZipRead {
            path: path.to_path_buf(),
            source: e,
        })?;

        // 1. Manifest.
        let manifest: CmpManifest = {
            let mut f = zip.by_name("cognition.toml").map_err(|_| {
                VerifyError::MissingEntry {
                    entry: "cognition.toml".into(),
                    reason: "archive is not a valid CMP",
                }
            })?;
            let mut s = String::new();
            f.read_to_string(&mut s).map_err(|e| VerifyError::Io {
                path: path.to_path_buf(),
                source: e,
            })?;
            toml::from_str(&s).map_err(|e| VerifyError::ManifestParse {
                entry: "cognition.toml".into(),
                source: e,
            })?
        };

        let verification = manifest.verification.as_ref().ok_or_else(|| {
            VerifyError::MissingEntry {
                entry: "[verification]".into(),
                reason: "manifest has no [verification] section — nothing to run",
            }
        })?;

        // 2. Suite.
        let suite: VerificationSuite = {
            let mut f = zip.by_name(&verification.suite).map_err(|_| {
                VerifyError::MissingEntry {
                    entry: verification.suite.clone(),
                    reason: "[verification].suite points at a missing entry",
                }
            })?;
            let mut s = String::new();
            f.read_to_string(&mut s).map_err(|e| VerifyError::Io {
                path: path.to_path_buf(),
                source: e,
            })?;
            toml::from_str(&s).map_err(|e| VerifyError::SuiteParse {
                entry: verification.suite.clone(),
                source: e,
            })?
        };
        suite
            .validate()
            .map_err(|source| VerifyError::SuiteInvalid { source })?;

        // 3. Composed wasm — canonical path per CMP format.
        let composed_wasm: Vec<u8> = {
            let mut f = zip.by_name("composed/pipeline.wasm").map_err(|_| {
                VerifyError::MissingEntry {
                    entry: "composed/pipeline.wasm".into(),
                    reason: "archive has no composed pipeline to invoke",
                }
            })?;
            let mut buf = Vec::new();
            f.read_to_end(&mut buf).map_err(|e| VerifyError::Io {
                path: path.to_path_buf(),
                source: e,
            })?;
            buf
        };

        Ok(Self {
            composed_wasm,
            suite,
            registry,
        })
    }

    /// Alternate constructor for callers that have already
    /// extracted the pieces (e.g. tests that skip the archive
    /// step). Same shape as `open` after the archive crack.
    pub fn from_parts(
        composed_wasm: Vec<u8>,
        suite: VerificationSuite,
        registry: RunnerRegistry,
    ) -> Self {
        Self {
            composed_wasm,
            suite,
            registry,
        }
    }

    /// Iterate every vector, dispatch to its registered
    /// runner, aggregate. Vectors without a registered runner
    /// become `Skipped` — the report still enumerates them so
    /// callers can see what would be exercised in a fuller
    /// registry.
    pub fn run_all(&self) -> Result<RunReport, VerifyError> {
        let mut report = RunReport::default();
        for v in &self.suite.vectors {
            let outcome = match self.registry.get(&v.capability) {
                Some(r) => r.run(v, &self.composed_wasm),
                None => VectorOutcome::Skipped {
                    reason: format!("no runner registered for {}", v.capability),
                },
            };
            match &outcome {
                VectorOutcome::Passed => report.passed += 1,
                VectorOutcome::Failed { .. } => report.failed += 1,
                VectorOutcome::Skipped { .. } => report.skipped += 1,
                VectorOutcome::Errored { .. } => report.errored += 1,
            }
            report.per_vector.push(VectorRun {
                name: v.name.clone(),
                capability: v.capability.clone(),
                outcome,
            });
        }
        Ok(report)
    }

    /// Read-only access to the parsed suite, useful for
    /// downstream tooling that wants to enumerate before
    /// running (e.g. `--only <name>` filters).
    pub fn suite(&self) -> &VerificationSuite {
        &self.suite
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_suite() -> VerificationSuite {
        VerificationSuite {
            vectors: vec![
                VerificationVector {
                    name: "hello".into(),
                    capability: "tegmentum:ai/speech@0.1.0".into(),
                    input: toml::from_str(r#"text = "Hello""#).unwrap(),
                    expected: toml::from_str(r#"sample-rate = 22050"#).unwrap(),
                    tolerance: None,
                },
                VerificationVector {
                    name: "unknown-cap".into(),
                    capability: "tegmentum:ai/text-generation@0.1.0".into(),
                    input: toml::from_str(r#"prompt = "hi""#).unwrap(),
                    expected: toml::from_str(r#"tokens = 10"#).unwrap(),
                    tolerance: None,
                },
            ],
        }
    }

    #[test]
    fn mock_runner_reports_passed() {
        let mut registry = RunnerRegistry::new();
        registry.insert("tegmentum:ai/speech@0.1.0", Box::new(MockCapabilityRunner));
        let runner = VerifyRunner::from_parts(vec![], make_suite(), registry);
        let report = runner.run_all().unwrap();
        assert_eq!(report.passed, 1);
        assert_eq!(report.skipped, 1);
        assert_eq!(report.failed, 0);
        assert!(report.is_clean());
    }

    #[test]
    fn empty_registry_skips_all_vectors() {
        let runner = VerifyRunner::from_parts(vec![], make_suite(), RunnerRegistry::new());
        let report = runner.run_all().unwrap();
        assert_eq!(report.skipped, 2);
        assert_eq!(report.passed, 0);
    }

    #[test]
    fn per_vector_records_carry_outcome() {
        let mut registry = RunnerRegistry::new();
        registry.insert("tegmentum:ai/speech@0.1.0", Box::new(MockCapabilityRunner));
        let runner = VerifyRunner::from_parts(vec![], make_suite(), registry);
        let report = runner.run_all().unwrap();
        assert_eq!(report.per_vector.len(), 2);
        assert!(matches!(
            report.per_vector[0].outcome,
            VectorOutcome::Passed
        ));
        assert!(matches!(
            report.per_vector[1].outcome,
            VectorOutcome::Skipped { .. }
        ));
    }

    #[test]
    fn is_clean_false_when_failures_present() {
        struct AlwaysFail;
        impl CapabilityRunner for AlwaysFail {
            fn capability(&self) -> &str {
                "test:always/fail@0.1.0"
            }
            fn run(&self, _: &VerificationVector, _: &[u8]) -> VectorOutcome {
                VectorOutcome::Failed { diff: "always".into() }
            }
        }
        let mut registry = RunnerRegistry::new();
        registry.insert("tegmentum:ai/speech@0.1.0", Box::new(AlwaysFail));
        let runner = VerifyRunner::from_parts(vec![], make_suite(), registry);
        let report = runner.run_all().unwrap();
        assert_eq!(report.failed, 1);
        assert!(!report.is_clean());
    }
}
