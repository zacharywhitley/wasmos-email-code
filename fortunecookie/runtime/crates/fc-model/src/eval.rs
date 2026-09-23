//! `fc-model eval` — run an [`IssuanceRule`] against a fixture
//! [`IdentityContext`] and print the decision.
//!
//! Predicate / approval rules require an in-memory registry —
//! `--predicate id=allow|deny` and `--approval id=allow|deny`
//! populate the reference registry with a fixed-outcome mock. Rule
//! sets that don't reference either primitive can omit both flags.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use security_model_core::{CompiledModel, IssuanceRule, PredicateContentHash, PredicateSpec};
use security_model_iam::{
    evaluate, ApprovalDecision, Decision, IdentityContext, IssuanceContext,
    MemoryApprovalRegistry, ReferenceRegistry, RegistryHooks,
};
use serde::Serialize;

use crate::ExitCode;

/// Command-line inputs `fc-model eval` consumes.
#[derive(Clone, Debug)]
pub struct EvalArgs {
    /// Path to a compiled-model JSON file.
    pub model: std::path::PathBuf,
    /// Path to an issuance-rule JSON file.
    pub rule: std::path::PathBuf,
    /// Path to an identity-context JSON file.
    pub identity: std::path::PathBuf,
    /// Wall-clock timestamp (POSIX seconds) to stamp on the
    /// evaluation context.
    pub now: i64,
    /// Optional resource string the rule set may consult.
    pub resource: Option<String>,
    /// `id=allow|deny` seeds — the `id` is registered as a
    /// pure-Rust predicate that returns the requested decision.
    pub predicate: Vec<String>,
    /// `id=approved|denied|pending|expired|unknown` seeds for the
    /// approval registry.
    pub approval: Vec<String>,
    /// Emit JSON instead of the human render.
    pub json: bool,
}

/// The report `fc-model eval` emits.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    /// The evaluated decision.
    pub decision: DecisionRepr,
    /// The model id the evaluation ran against.
    pub model_id: String,
    /// The rule kind at the AST root (`all`, `any`, `not`,
    /// `attribute`, `relationship`, `predicate`, `approval`). Handy
    /// for pipelines that switch on it without re-parsing the rule
    /// input.
    pub rule_kind: &'static str,
}

/// Wire form of a [`Decision`]. Kept as its own type so consumers
/// of the JSON output can pattern-match without pulling the enum
/// in-tree.
///
/// FC-0033 §15 added the [`DecisionRepr::Indeterminate`] variant;
/// the existing `"allow"` / `"deny"` wire strings are unchanged
/// for backward compatibility.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum DecisionRepr {
    /// [`Decision::Allow`].
    Allow,
    /// [`Decision::Deny`].
    Deny,
    /// [`Decision::Indeterminate`]. A short human-readable
    /// diagnosis is inlined so JSON consumers can display "why"
    /// without pulling the full evaluator surface in.
    Indeterminate {
        /// Short diagnosis lifted from the evaluator's
        /// [`security_model_iam::IndeterminateReason`].
        detail: String,
    },
}

impl From<Decision> for DecisionRepr {
    fn from(d: Decision) -> Self {
        match d {
            Decision::Allow => DecisionRepr::Allow,
            Decision::Deny => DecisionRepr::Deny,
            Decision::Indeterminate { reason } => DecisionRepr::Indeterminate {
                detail: match reason {
                    security_model_iam::IndeterminateReason::EvidenceUnavailable {
                        source,
                        detail,
                        ..
                    } => format!("evidence from `{source}` unavailable: {detail}"),
                    security_model_iam::IndeterminateReason::EvaluationError { detail } => {
                        format!("evaluation error: {detail}")
                    }
                },
            },
        }
    }
}

/// Run `fc-model eval`.
pub fn run(args: &EvalArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
    // Read + parse each JSON input.
    let model: CompiledModel = match read_json(&args.model, stderr, "model") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let rule: IssuanceRule = match read_json(&args.rule, stderr, "rule") {
        Ok(v) => v,
        Err(code) => return code,
    };
    let identity: IdentityContext = match read_json(&args.identity, stderr, "identity") {
        Ok(v) => v,
        Err(code) => return code,
    };

    // Wire predicate / approval mocks.
    let mut predicates = ReferenceRegistry::new();
    for spec in &args.predicate {
        let (id, decision) = match parse_kv_decision(spec) {
            Ok(pair) => pair,
            Err(msg) => {
                let _ = writeln!(stderr, "fc-model eval: --predicate: {msg}");
                return ExitCode::Config;
            }
        };
        let decided = decision;
        predicates.register(
            PredicateSpec::pure(id.clone(), PredicateContentHash([0u8; 32])),
            Arc::new(move |_| Ok(decided.clone())),
        );
    }
    let mut approvals = MemoryApprovalRegistry::new();
    for spec in &args.approval {
        let (id, decision) = match parse_kv_approval(spec) {
            Ok(pair) => pair,
            Err(msg) => {
                let _ = writeln!(stderr, "fc-model eval: --approval: {msg}");
                return ExitCode::Config;
            }
        };
        approvals.set(id, decision);
    }
    let hooks = RegistryHooks::new(&predicates, &approvals);

    // Build the context + evaluate.
    let mut ctx = IssuanceContext::new(&model, identity, args.now);
    if let Some(r) = &args.resource {
        ctx = ctx.with_resource(r.clone());
    }
    if let Err(e) = ctx.validate() {
        let _ = writeln!(stderr, "fc-model eval: identity does not ground: {e}");
        return ExitCode::Framing;
    }
    let decision = match evaluate(&rule, &ctx, &hooks) {
        Ok(d) => d,
        Err(e) => {
            let _ = writeln!(stderr, "fc-model eval: evaluator: {e}");
            return ExitCode::Framing;
        }
    };
    let report = Report {
        decision: decision.clone().into(),
        model_id: model.id.to_string(),
        rule_kind: rule_kind(&rule),
    };

    if args.json {
        if let Err(e) = serde_json::to_writer_pretty(&mut *stdout, &report) {
            let _ = writeln!(stderr, "fc-model eval: writing output: {e}");
            return ExitCode::Framing;
        }
        let _ = writeln!(stdout);
    } else if let Err(e) = write_human(stdout, &report) {
        let _ = writeln!(stderr, "fc-model eval: writing output: {e}");
        return ExitCode::Framing;
    }

    match decision {
        Decision::Allow => ExitCode::Allow,
        Decision::Deny => ExitCode::Deny,
        // FC-0033 §24 + §27: Indeterminate is fail-closed for
        // access control (mapped to `false` by the Boolean-facing
        // compat surface) but distinguished at the CLI so a
        // pipeline can retry vs. treat as final denial.
        Decision::Indeterminate { .. } => ExitCode::Indeterminate,
    }
}

fn read_json<T: serde::de::DeserializeOwned>(
    path: &Path,
    stderr: &mut dyn Write,
    label: &str,
) -> Result<T, ExitCode> {
    let bytes = std::fs::read(path).map_err(|e| {
        let _ = writeln!(stderr, "fc-model eval: reading {label}: {e}");
        ExitCode::Config
    })?;
    serde_json::from_slice(&bytes).map_err(|e| {
        let _ = writeln!(stderr, "fc-model eval: parsing {label} JSON: {e}");
        ExitCode::Framing
    })
}

pub(crate) fn parse_kv_decision(s: &str) -> Result<(String, Decision), String> {
    let (k, v) = s
        .split_once('=')
        .ok_or_else(|| format!("expected `id=allow|deny`, got `{s}`"))?;
    let d = match v.trim().to_ascii_lowercase().as_str() {
        "allow" => Decision::Allow,
        "deny" => Decision::Deny,
        other => return Err(format!("unknown decision `{other}` (expected allow|deny)")),
    };
    Ok((k.trim().to_string(), d))
}

pub(crate) fn parse_kv_approval(s: &str) -> Result<(String, ApprovalDecision), String> {
    let (k, v) = s
        .split_once('=')
        .ok_or_else(|| format!("expected `id=<state>`, got `{s}`"))?;
    let d = match v.trim().to_ascii_lowercase().as_str() {
        "approved" => ApprovalDecision::Approved,
        "denied" => ApprovalDecision::Denied,
        "pending" => ApprovalDecision::Pending,
        "expired" => ApprovalDecision::Expired,
        "unknown" => ApprovalDecision::Unknown,
        other => {
            return Err(format!(
                "unknown approval state `{other}` (expected approved|denied|pending|expired|unknown)"
            ))
        }
    };
    Ok((k.trim().to_string(), d))
}

fn rule_kind(rule: &IssuanceRule) -> &'static str {
    match rule {
        IssuanceRule::All { .. } => "all",
        IssuanceRule::Any { .. } => "any",
        IssuanceRule::Not { .. } => "not",
        IssuanceRule::Attribute { .. } => "attribute",
        IssuanceRule::Relationship { .. } => "relationship",
        IssuanceRule::Predicate { .. } => "predicate",
        IssuanceRule::Approval { .. } => "approval",
    }
}

fn write_human(w: &mut dyn Write, r: &Report) -> std::io::Result<()> {
    writeln!(
        w,
        "decision  : {}",
        match &r.decision {
            DecisionRepr::Allow => "allow",
            DecisionRepr::Deny => "deny",
            DecisionRepr::Indeterminate { .. } => "indeterminate",
        }
    )?;
    writeln!(w, "model-id  : {}", r.model_id)?;
    writeln!(w, "rule-kind : {}", r.rule_kind)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_kv_decision_accepts_lower_and_upper() {
        assert_eq!(
            parse_kv_decision("foo=allow").unwrap(),
            ("foo".into(), Decision::Allow)
        );
        assert_eq!(
            parse_kv_decision("bar = DENY").unwrap(),
            ("bar".into(), Decision::Deny)
        );
    }

    #[test]
    fn parse_kv_decision_rejects_unknown_value() {
        assert!(parse_kv_decision("x=maybe").is_err());
        assert!(parse_kv_decision("no-equals").is_err());
    }

    #[test]
    fn parse_kv_approval_covers_every_state() {
        assert_eq!(
            parse_kv_approval("a=approved").unwrap().1,
            ApprovalDecision::Approved
        );
        assert_eq!(
            parse_kv_approval("a=denied").unwrap().1,
            ApprovalDecision::Denied
        );
        assert_eq!(
            parse_kv_approval("a=pending").unwrap().1,
            ApprovalDecision::Pending
        );
        assert_eq!(
            parse_kv_approval("a=expired").unwrap().1,
            ApprovalDecision::Expired
        );
        assert_eq!(
            parse_kv_approval("a=unknown").unwrap().1,
            ApprovalDecision::Unknown
        );
    }

    #[test]
    fn rule_kind_returns_variant_name() {
        assert_eq!(
            rule_kind(&IssuanceRule::All { children: vec![] }),
            "all"
        );
        assert_eq!(
            rule_kind(&IssuanceRule::Predicate {
                id: "p".into()
            }),
            "predicate"
        );
    }
}
