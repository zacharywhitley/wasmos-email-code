//! `fc-model explain` — run [`security_model_iam::evaluate_traced`]
//! against a fixture identity and print the trace tree.
//!
//! Same inputs as `fc-model eval`; the difference is the output.
//! `eval` returns a top-line decision (Allow/Deny) — useful for
//! CI gates. `explain` returns *why* — the tree of every rule
//! branch that was visited, the decision each reached, and a
//! one-line reason for each leaf. Short-circuit evidence is
//! preserved: an `all` combinator that resolved early lists only
//! the children the evaluator actually visited.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use security_model_core::{IssuanceRule, PredicateContentHash, PredicateSpec};
use security_model_iam::{
    evaluate_traced, ApprovalDecision, Decision, IdentityContext, IssuanceContext,
    MemoryApprovalRegistry, ReferenceRegistry, RegistryHooks, Step, StepKind, Trace,
};
use serde::Serialize;

use crate::ExitCode;

/// Command-line inputs for `fc-model explain`. Mirrors
/// [`crate::eval::EvalArgs`] one-to-one so a caller can flip
/// between `eval` and `explain` without changing the invocation.
#[derive(Clone, Debug)]
pub struct ExplainArgs {
    /// Compiled-model JSON (or raw TOML/JSON source).
    pub model: std::path::PathBuf,
    /// Issuance-rule JSON.
    pub rule: std::path::PathBuf,
    /// Identity-context JSON.
    pub identity: std::path::PathBuf,
    /// Wall-clock timestamp (POSIX seconds).
    pub now: i64,
    /// Optional resource string.
    pub resource: Option<String>,
    /// `id=allow|deny` predicate mock (repeatable).
    pub predicate: Vec<String>,
    /// `id=approved|denied|pending|expired|unknown` approval
    /// mock (repeatable).
    pub approval: Vec<String>,
    /// Emit JSON.
    pub json: bool,
}

/// The report `fc-model explain` emits.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    /// The top-level decision.
    pub decision: Decision,
    /// The compiled model's id (hex).
    pub model_id: String,
    /// The full trace tree.
    pub trace: Trace,
}

/// Run `fc-model explain`.
pub fn run(args: &ExplainArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
    let model = match crate::inspect::load_or_compile_model(&args.model, stderr) {
        Ok(m) => m,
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

    // Wire predicate / approval mocks. Reuses the same parsers
    // `fc-model eval` uses so operators see one syntax.
    let mut predicates = ReferenceRegistry::new();
    for spec in &args.predicate {
        let (id, decision) = match crate::eval::parse_kv_decision(spec) {
            Ok(pair) => pair,
            Err(msg) => {
                let _ = writeln!(stderr, "fc-model explain: --predicate: {msg}");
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
        let (id, decision) = match crate::eval::parse_kv_approval(spec) {
            Ok(pair) => pair,
            Err(msg) => {
                let _ = writeln!(stderr, "fc-model explain: --approval: {msg}");
                return ExitCode::Config;
            }
        };
        approvals.set(id, decision);
    }
    let hooks = RegistryHooks::new(&predicates, &approvals);

    // Build + validate context.
    let mut ctx = IssuanceContext::new(&model, identity, args.now);
    if let Some(r) = &args.resource {
        ctx = ctx.with_resource(r.clone());
    }
    if let Err(e) = ctx.validate() {
        let _ = writeln!(stderr, "fc-model explain: identity does not ground: {e}");
        return ExitCode::Framing;
    }
    let (decision, trace) = match evaluate_traced(&rule, &ctx, &hooks) {
        Ok(pair) => pair,
        Err(e) => {
            let _ = writeln!(stderr, "fc-model explain: evaluator: {e}");
            return ExitCode::Framing;
        }
    };
    let report = Report {
        decision: decision.clone(),
        model_id: model.id.to_string(),
        trace,
    };
    // Silence dead-code lint on unused ApprovalDecision import when
    // this file is compiled alone (the type is referenced through
    // MemoryApprovalRegistry::set signatures indirectly).
    let _ = std::marker::PhantomData::<ApprovalDecision>;

    if args.json {
        if let Err(e) = serde_json::to_writer_pretty(&mut *stdout, &report) {
            let _ = writeln!(stderr, "fc-model explain: writing output: {e}");
            return ExitCode::Framing;
        }
        let _ = writeln!(stdout);
    } else if let Err(e) = write_human(stdout, &report) {
        let _ = writeln!(stderr, "fc-model explain: writing output: {e}");
        return ExitCode::Framing;
    }

    match decision {
        Decision::Allow => ExitCode::Allow,
        Decision::Deny => ExitCode::Deny,
        Decision::Indeterminate { .. } => ExitCode::Indeterminate,
    }
}

fn read_json<T: serde::de::DeserializeOwned>(
    path: &Path,
    stderr: &mut dyn Write,
    label: &str,
) -> Result<T, ExitCode> {
    let bytes = std::fs::read(path).map_err(|e| {
        let _ = writeln!(stderr, "fc-model explain: reading {label}: {e}");
        ExitCode::Config
    })?;
    serde_json::from_slice(&bytes).map_err(|e| {
        let _ = writeln!(stderr, "fc-model explain: parsing {label} JSON: {e}");
        ExitCode::Framing
    })
}

fn write_human(w: &mut dyn Write, r: &Report) -> std::io::Result<()> {
    writeln!(
        w,
        "decision  : {}",
        match &r.decision {
            Decision::Allow => "allow",
            Decision::Deny => "deny",
            Decision::Indeterminate { .. } => "indeterminate",
        }
    )?;
    writeln!(w, "model-id  : {}", r.model_id)?;
    writeln!(w, "trace     :")?;
    render_step(w, &r.trace.root, 0)
}

fn render_step(w: &mut dyn Write, step: &Step, depth: usize) -> std::io::Result<()> {
    let indent = "  ".repeat(depth);
    let bullet = match &step.decision {
        Decision::Allow => "+",
        Decision::Deny => "-",
        // "?" mirrors the SMT tradition — the decision is
        // "unknown" (FC-0033 §15). Operators reading a rendered
        // trace can spot indeterminate branches at a glance.
        Decision::Indeterminate { .. } => "?",
    };
    writeln!(
        w,
        "{indent}{bullet} [{kind:?}] {reason}",
        kind = step.kind,
        reason = step.reason
    )?;
    for child in &step.children {
        render_step(w, child, depth + 1)?;
    }
    Ok(())
}

// Make the compiler stop complaining about the informative
// `StepKind` re-export when only used via Debug.
const _: fn() = || {
    let _ = StepKind::All;
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_step_renders_indented_tree() {
        let step = Step {
            kind: StepKind::All,
            decision: Decision::Allow,
            reason: "root".into(),
            children: vec![Step {
                kind: StepKind::Attribute,
                decision: Decision::Allow,
                reason: "verified".into(),
                children: vec![],
            }],
        };
        let mut buf: Vec<u8> = Vec::new();
        render_step(&mut buf, &step, 0).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.contains("+ [All]"));
        assert!(s.contains("  + [Attribute]"));
        assert!(s.contains("verified"));
    }

    #[test]
    fn deny_leaf_uses_minus_bullet() {
        let step = Step {
            kind: StepKind::Attribute,
            decision: Decision::Deny,
            reason: "verified was false".into(),
            children: vec![],
        };
        let mut buf: Vec<u8> = Vec::new();
        render_step(&mut buf, &step, 0).unwrap();
        assert!(String::from_utf8(buf).unwrap().starts_with("- ["));
    }
}
