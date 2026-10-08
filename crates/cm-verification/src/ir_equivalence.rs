//! Component IR equivalence checking (Phase 3 — ADR-0038).
//!
//! Two concerns in this module:
//!
//! 1. **Reading pass metadata.** [`PassContract`] mirrors the shape
//!    of `component_opt::VerificationContract` for the orchestrator's
//!    side. The two types stay structurally equivalent (checked by
//!    the companion test in `tests/pass_contract_e2e.rs`); the
//!    orchestrator reads them to decide which pipeline-level checks
//!    apply when a pass runs.
//!
//! 2. **Z3 equivalence trait.** [`EquivalenceChecker`] is the
//!    production interface for before/after IR equivalence proofs.
//!    The default [`NoopChecker`] always returns `Unsupported` — a
//!    real Z3 backend lands in a follow-on when the sibling
//!    `component-opt-z3-wasmos` crate is wired through.
//!
//! See docs/adr/ADR-0038-component-opt-verification-contracts.md.

use serde::{Deserialize, Serialize};

/// Serializable mirror of `component_opt::VerificationContract`.
///
/// The orchestrator stores a snapshot of a pass's contract alongside
/// its before/after IR hashes so each verification run's evidence
/// bundle records exactly which obligations the pass declared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassContract {
    /// Pass stable identifier (= `Pass::name()`).
    pub pass_id: String,
    /// Monotonic version.
    pub version: u32,
    /// Semantic domains the pass could touch (serialized as strings).
    pub semantic_domains: Vec<String>,
    /// Named preconditions the pass requires.
    pub preconditions: Vec<String>,
    /// Properties the pass claims to preserve.
    pub preserved_properties: Vec<String>,
    /// Strategy label.
    pub verification_strategy: String,
}

/// Snapshot a `component_opt::VerificationContract` into the
/// orchestrator's serializable form.
///
/// Kept as a free function (not a `From` impl) because the two types
/// live in different crates and we want the mapping to be explicit —
/// adding a new `SemanticDomain` variant in `component-opt` fails
/// this file at compile time, not silently.
#[must_use]
pub fn snapshot(c: &component_opt::VerificationContract) -> PassContract {
    PassContract {
        pass_id: c.pass_id.to_string(),
        version: c.version,
        semantic_domains: c
            .semantic_domains
            .iter()
            .map(|d| match d {
                component_opt::SemanticDomain::Structural => "structural",
                component_opt::SemanticDomain::Abi => "abi",
                component_opt::SemanticDomain::Resources => "resources",
                component_opt::SemanticDomain::Linking => "linking",
                component_opt::SemanticDomain::Authority => "authority",
                component_opt::SemanticDomain::Scheduling => "scheduling",
            })
            .map(str::to_string)
            .collect(),
        preconditions: c.preconditions.iter().map(|s| (*s).to_string()).collect(),
        preserved_properties: c
            .preserved_properties
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        verification_strategy: match c.verification_strategy {
            component_opt::VerificationStrategy::Structural => "structural",
            component_opt::VerificationStrategy::SmtEquivalence => "smt-equivalence",
            component_opt::VerificationStrategy::DifferentialExecution => "differential-execution",
            component_opt::VerificationStrategy::ModelChecked => "model-checked",
        }
        .to_string(),
    }
}

/// Equivalence-check interface for optimizer passes.
///
/// The orchestrator calls [`EquivalenceChecker::check`] with the
/// before and after IR plus a pass's declared contract. Backends
/// are:
///
/// - [`NoopChecker`] — always returns `Unsupported`. The ambient
///   default when no Z3 backend is wired.
/// - A future `Z3Checker` using `component-opt-z3-wasmos` — lands
///   when the sibling crate's `z3-wasm` plumbing is production-ready.
pub trait EquivalenceChecker {
    /// Attempt to prove the two programs are equivalent under the
    /// pass's declared contract.
    fn check(
        &self,
        before_ir_hash: &str,
        after_ir_hash: &str,
        contract: &PassContract,
    ) -> EquivalenceResult;
}

/// Outcome of one equivalence check.
///
/// `Proven` is strictly stronger than `PassedBounded` from
/// [`crate::VerificationStatus`]: a proven equivalence under the
/// encoded semantics holds for every input the semantics admits.
/// `Unsupported` is the correct default — a solver that times out,
/// a semantics gap, or a missing backend all surface here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum EquivalenceResult {
    /// Proven equivalent within the pass's declared encoding.
    Proven {
        /// Human-readable encoding label (e.g. `"bit-vector-32"`).
        encoding: String,
    },
    /// Counterexample: concrete input where before + after differ.
    Counterexample {
        /// Opaque evidence payload. Format is encoding-specific.
        witness: String,
    },
    /// Backend ran but the question could not be settled.
    Inconclusive {
        /// Why.
        reason: String,
    },
    /// The question is outside the current backend's scope.
    Unsupported {
        /// Why (missing feature, no backend, etc).
        reason: String,
    },
}

/// Default checker. Always returns `Unsupported`.
///
/// The orchestrator installs this when no Z3 backend is available.
/// It is NOT a silent pass — the surrounding verification status
/// reports `Unsupported`, which CI treats as "block or waiver" per
/// ADR-0037 §Verification status.
#[derive(Debug, Clone, Default)]
pub struct NoopChecker;

impl EquivalenceChecker for NoopChecker {
    fn check(
        &self,
        _before_ir_hash: &str,
        _after_ir_hash: &str,
        _contract: &PassContract,
    ) -> EquivalenceResult {
        EquivalenceResult::Unsupported {
            reason: "no SMT backend installed; configure Z3 or run with --skip-equivalence"
                .to_string(),
        }
    }
}

/// Z3-backed equivalence checker (Phase 3.5).
///
/// Shells out to the system `z3` binary with an SMT-LIB2 script
/// rather than linking against libz3 — this keeps the crate's build
/// portable (no bindgen dep, no C header lookup).  The actual
/// reasoning is identical; `z3` is driven in its text-interface
/// mode, which it supports natively.
///
/// The current encoding handles bit-vector equivalences for scalar
/// operations: given two closed `u32 → u32` functions as symbolic
/// expressions, decide whether they agree on every input.
///
/// This is a demonstrator — real IR pass equivalence lives in the
/// component-opt-z3-wasmos crate (project memory
/// `reference_z3_wasm_location`); the checker here proves the
/// orchestrator-side interface is wired, not that every pass has an
/// encoding yet.
pub mod z3_backend {
    use super::{EquivalenceChecker, EquivalenceResult, PassContract};
    use std::io::Write;
    use std::process::{Command, Stdio};

    /// A single scalar operation describable as a symbolic bit-vector
    /// expression over one 32-bit input. Enough shapes to demonstrate
    /// Proven + Counterexample paths without opening a full IR
    /// translator.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum BvOp {
        /// `f(x) = x`
        Identity,
        /// `f(x) = x + k` (constant k)
        AddConst(u32),
        /// `f(x) = x | 0` — equivalent to Identity under bit-vector
        /// semantics.
        OrZero,
        /// `f(x) = x * 2` — distinct from Identity.
        MulTwo,
    }

    /// Z3-backed checker. Call `prove_equivalent` to compare two
    /// `BvOp`s over `u32`.
    #[derive(Debug, Default, Clone)]
    pub struct Z3Checker;

    impl Z3Checker {
        /// Prove `before(x) = after(x)` for all `x: u32`, or return a
        /// counterexample x.
        pub fn prove_equivalent(&self, before: BvOp, after: BvOp) -> EquivalenceResult {
            // SMT-LIB2 script.  Fixed-width BV32; the assertion is
            // the negation of equivalence — an unsat check means the
            // two agree on every input.
            let script = format!(
                "(set-logic QF_BV)\n\
                 (declare-fun x () (_ BitVec 32))\n\
                 (define-fun before () (_ BitVec 32) {})\n\
                 (define-fun after () (_ BitVec 32) {})\n\
                 (assert (not (= before after)))\n\
                 (check-sat)\n\
                 (get-model)\n",
                encode(before),
                encode(after),
            );
            let output = match Command::new("z3")
                .args(["-in", "-smt2"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
            {
                Ok(mut child) => {
                    if let Some(mut stdin) = child.stdin.take() {
                        if stdin.write_all(script.as_bytes()).is_err() {
                            return EquivalenceResult::Unsupported {
                                reason: "could not write to z3 stdin".to_string(),
                            };
                        }
                    }
                    match child.wait_with_output() {
                        Ok(o) => o,
                        Err(e) => {
                            return EquivalenceResult::Unsupported {
                                reason: format!("z3 wait failed: {e}"),
                            }
                        }
                    }
                }
                Err(e) => {
                    return EquivalenceResult::Unsupported {
                        reason: format!(
                            "could not spawn z3: {e} (install z3 or run with --skip-equivalence)"
                        ),
                    }
                }
            };
            let out = String::from_utf8_lossy(&output.stdout);
            let first_line = out.lines().next().unwrap_or("").trim();
            match first_line {
                "unsat" => EquivalenceResult::Proven {
                    encoding: "bit-vector-32".to_string(),
                },
                "sat" => {
                    // Parse `(define-fun x () (_ BitVec 32) #x…)` from
                    // the model.
                    let witness = parse_bv_witness(&out).unwrap_or_else(|| "unknown".to_string());
                    EquivalenceResult::Counterexample {
                        witness: format!("x = {witness}"),
                    }
                }
                "unknown" | "" => EquivalenceResult::Inconclusive {
                    reason: "z3 returned Unknown or empty output".to_string(),
                },
                other => EquivalenceResult::Inconclusive {
                    reason: format!("z3 returned unexpected first token: {other}"),
                },
            }
        }
    }

    impl EquivalenceChecker for Z3Checker {
        fn check(
            &self,
            _before_ir_hash: &str,
            _after_ir_hash: &str,
            _contract: &PassContract,
        ) -> EquivalenceResult {
            // The IR-level dispatch belongs in the sibling
            // component-opt-z3-wasmos crate.  Returning Unsupported
            // here when the caller handed only hashes is correct:
            // Z3 needs the SMT encoding, which hashes don't carry.
            EquivalenceResult::Unsupported {
                reason: "Z3Checker needs symbolic input; call prove_equivalent directly"
                    .to_string(),
            }
        }
    }

    fn encode(op: BvOp) -> String {
        match op {
            BvOp::Identity => "x".to_string(),
            BvOp::AddConst(k) => format!("(bvadd x (_ bv{k} 32))"),
            BvOp::OrZero => "(bvor x (_ bv0 32))".to_string(),
            BvOp::MulTwo => "(bvmul x (_ bv2 32))".to_string(),
        }
    }

    /// Discharge an SMT-LIB2 proof file against `z3`.  The file
    /// must have `(check-sat)` as its final command; this helper
    /// invokes z3 and interprets its first line of output into an
    /// [`EquivalenceResult`]:
    ///
    /// - `unsat` → `Proven` (the asserted negation of the property
    ///   is unsatisfiable, i.e. the property holds).
    /// - `sat`   → `Counterexample` (property fails).
    /// - `unknown` or other → `Inconclusive`.
    ///
    /// Used to discharge pass-level translation-validation proofs
    /// under `verification/component-model/smt/<pass>/<property>.smt2`.
    ///
    /// # Errors
    ///
    /// Returns `Unsupported` if `z3` can't be spawned (toolchain
    /// not installed) and `Inconclusive` on parse ambiguity.
    pub fn prove_pass_file(path: &std::path::Path) -> EquivalenceResult {
        let output = match Command::new("z3").arg(path).output() {
            Ok(o) => o,
            Err(e) => {
                return EquivalenceResult::Unsupported {
                    reason: format!("could not spawn z3: {e}"),
                };
            }
        };
        let out = String::from_utf8_lossy(&output.stdout);
        let first = out.lines().next().unwrap_or("").trim();
        match first {
            "unsat" => EquivalenceResult::Proven {
                encoding: path.to_string_lossy().into_owned(),
            },
            "sat" => EquivalenceResult::Counterexample {
                witness: out.into_owned(),
            },
            "unknown" | "" => EquivalenceResult::Inconclusive {
                reason: "z3 returned Unknown or empty output".into(),
            },
            other => EquivalenceResult::Inconclusive {
                reason: format!("z3 returned unexpected first token: {other}"),
            },
        }
    }

    fn parse_bv_witness(out: &str) -> Option<String> {
        // Z3's model line for a 32-bit BV: `(define-fun x () (_ BitVec 32) #x…)`
        // or `#b…` for binary.  Lift the hex/bin literal verbatim.
        for line in out.lines() {
            let line = line.trim();
            if line.contains("x () (_ BitVec 32)") {
                if let Some(start) = line.rfind('#') {
                    let end = line[start..]
                        .find(|c: char| c == ')')
                        .map(|i| start + i)
                        .unwrap_or(line.len());
                    return Some(line[start..end].trim().to_string());
                }
            }
        }
        None
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn z3_available() -> bool {
            Command::new("z3").arg("--version").output().is_ok()
        }

        #[test]
        fn identity_proves_equivalent_to_or_zero() {
            if !z3_available() {
                eprintln!("skipping: z3 not on PATH");
                return;
            }
            let r = Z3Checker.prove_equivalent(BvOp::Identity, BvOp::OrZero);
            assert!(matches!(r, EquivalenceResult::Proven { .. }), "{r:?}");
        }

        #[test]
        fn identity_and_mul_two_disagree_at_a_witness() {
            if !z3_available() {
                eprintln!("skipping: z3 not on PATH");
                return;
            }
            let r = Z3Checker.prove_equivalent(BvOp::Identity, BvOp::MulTwo);
            match r {
                EquivalenceResult::Counterexample { witness } => {
                    assert!(witness.starts_with("x = "), "{witness}");
                }
                other => panic!("expected counterexample, got {other:?}"),
            }
        }

        #[test]
        fn add_zero_proves_equivalent_to_identity() {
            if !z3_available() {
                eprintln!("skipping: z3 not on PATH");
                return;
            }
            let r = Z3Checker.prove_equivalent(BvOp::Identity, BvOp::AddConst(0));
            assert!(matches!(r, EquivalenceResult::Proven { .. }), "{r:?}");
        }

        #[test]
        fn dead_port_elim_preserves_reachable_ports() {
            if !z3_available() {
                eprintln!("skipping: z3 not on PATH");
                return;
            }
            let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("verification")
                .join("component-model")
                .join("smt")
                .join("dead_port_elim")
                .join("preserves_reachable.smt2");
            let r = prove_pass_file(&path);
            assert!(matches!(r, EquivalenceResult::Proven { .. }), "{r:?}");
        }

        #[test]
        fn dead_port_elim_does_not_add_ports() {
            if !z3_available() {
                eprintln!("skipping: z3 not on PATH");
                return;
            }
            let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("verification")
                .join("component-model")
                .join("smt")
                .join("dead_port_elim")
                .join("does_not_add_ports.smt2");
            let r = prove_pass_file(&path);
            assert!(matches!(r, EquivalenceResult::Proven { .. }), "{r:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_round_trips_dead_port_contract() {
        let c = component_opt::VerificationContract {
            pass_id: "dead-port-elim",
            version: 1,
            semantic_domains: &[
                component_opt::SemanticDomain::Structural,
                component_opt::SemanticDomain::Linking,
            ],
            preconditions: &[],
            preserved_properties: &["cm.component-instantiation:NoPartialPublish"],
            verification_strategy: component_opt::VerificationStrategy::Structural,
        };
        let s = snapshot(&c);
        assert_eq!(s.pass_id, "dead-port-elim");
        assert_eq!(s.semantic_domains, vec!["structural", "linking"]);
        assert_eq!(s.verification_strategy, "structural");
        let json = serde_json::to_string(&s).unwrap();
        let back: PassContract = serde_json::from_str(&json).unwrap();
        assert_eq!(back.pass_id, s.pass_id);
    }

    #[test]
    fn noop_checker_returns_unsupported() {
        let c = PassContract {
            pass_id: "x".into(),
            version: 1,
            semantic_domains: vec![],
            preconditions: vec![],
            preserved_properties: vec![],
            verification_strategy: "structural".into(),
        };
        let r = NoopChecker.check("hash-a", "hash-b", &c);
        assert!(matches!(r, EquivalenceResult::Unsupported { .. }));
    }
}
