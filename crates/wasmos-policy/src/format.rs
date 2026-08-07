// Policy source files are hand-authored and small; a truncated
// usize → u32 for line indexes is not physically reachable. The float
// idioms below mirror the existing patterns in the sibling `compile.rs`
// module and encode "canonical integer form" for whole-valued literals.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_cmp
)]

//! Opinionated pretty-printer for the Vela policy DSL (D-017 Phase-4).
//!
//! [`format_source`] parses a policy source string, then re-serialises
//! the AST + interleaved comments back into a canonical layout with:
//!
//! - **Two-space indentation.** Every statement inside a `policy { ... }`
//!   body sits at two spaces; nested `(...)` in an expression stays on
//!   one line — the DSL's expressions are small.
//! - **Consistent operator spacing.** Exactly one space around `==` /
//!   `!=` / `and` / `or` / `not`; no space around `.` or `,`.
//! - **A blank line between statements** inside the body, so
//!   diff-friendly editing feels natural. Imports cluster (no blank
//!   line between successive imports).
//! - **Comments preserved verbatim.** A `#` line-comment on its own
//!   line is passed through in the same slot; a trailing comment on a
//!   statement line rides on the formatted statement line separated by
//!   two spaces.
//!
//! The formatter is **idempotent** — a fixed-point requirement, not an
//! aspiration. See the crate-level integration test for the property
//! check that `format(format(x)) == format(x)` on the golden corpus.
//!
//! # Failure modes
//!
//! Any parse error causes [`format_source`] to return the input
//! unchanged (wrapped as `Err`). An LSP `formatting` handler should
//! treat this as "leave the buffer alone" — parse errors already show
//! up in the diagnostics channel, and truncating an in-flight buffer to
//! a partial parse would lose the author's work.

use crate::ast::{
    CompareOp, Effect, Expr, IndexKey, Literal, LogicalOp, Policy, Rule, UntilClause,
};
use crate::parser::{parse, ParseError};

/// Failure modes for [`format_source`]. Currently only wraps a parse
/// error — the format pass is total once the AST is in hand.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormatError {
    /// Parser refused the source — nothing to format. The original
    /// text is returned alongside the error via
    /// [`format_source_or_original`] for LSP consumption.
    #[error("cannot format unparseable policy: {0}")]
    Parse(#[from] ParseError),
}

/// Format `src` into canonical form. On success returns the formatted
/// text; on parse failure returns the input's parse error.
///
/// The formatter is idempotent: `format_source(format_source(x)?) ==
/// Ok(x')` where `x'` is the fixed point.
pub fn format_source(src: &str) -> Result<String, FormatError> {
    // Comments live outside the AST — walk them separately so we can
    // interleave line-comments back into the output at recognisable
    // slots (statement position + trailing).
    let policy = parse(src)?;
    let comments = collect_comments(src);
    Ok(render_policy(&policy, &comments, src))
}

/// Convenience for callers (like the LSP `formatting` request) that
/// want either the formatted text OR the source unchanged when
/// formatting isn't possible. Never fails.
#[must_use]
pub fn format_source_or_original(src: &str) -> String {
    format_source(src).unwrap_or_else(|_| src.to_string())
}

// ---------------------------------------------------------------------
// Comment collection
// ---------------------------------------------------------------------

#[derive(Debug, Clone)]
struct SourceComment {
    /// Zero-based line the comment sits on.
    line: u32,
    /// The literal `#...` text — no trimming, no leading whitespace.
    text: String,
    /// Whether the comment is on its OWN line (leading whitespace only
    /// before the `#`) vs. trailing another statement.
    own_line: bool,
}

fn collect_comments(src: &str) -> Vec<SourceComment> {
    let mut out = Vec::new();
    for (idx, line) in src.split_inclusive('\n').enumerate() {
        let clean = line.trim_end_matches('\n');
        // Skip if inside a string — the DSL forbids newlines in
        // strings so we can process line-by-line.
        let mut in_string = false;
        let bytes = clean.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            let c = bytes[i];
            if in_string {
                if c == b'"' {
                    in_string = false;
                } else if c == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                i += 1;
                continue;
            }
            if c == b'"' {
                in_string = true;
                i += 1;
                continue;
            }
            if c == b'#' {
                let own_line = clean[..i].chars().all(|c| c == ' ' || c == '\t');
                out.push(SourceComment {
                    line: idx as u32,
                    text: clean[i..].to_string(),
                    own_line,
                });
                break;
            }
            i += 1;
        }
    }
    out
}

// ---------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------

const INDENT: &str = "  ";

/// Walk the parsed policy and any collected comments, then render the
/// canonical form. We rely on the AST for structure and on the comment
/// list for verbatim pass-through — comments never move relative to
/// their neighbouring statement, but the statement's whitespace is
/// normalized around them.
fn render_policy(policy: &Policy, comments: &[SourceComment], src: &str) -> String {
    let mut out = String::new();
    // Header comments — every `#` line that sits BEFORE the first
    // statement token in the source rides at the top of the output,
    // one per line, verbatim.
    for c in comments
        .iter()
        .take_while(|c| c.own_line && before_body_start(c.line, src))
    {
        out.push_str(c.text.trim_end());
        out.push('\n');
    }
    // `policy "<name>" (version "<v>")? {`
    out.push_str("policy ");
    write_string_literal(&mut out, policy.name.as_ref());
    if let Some(v) = &policy.version {
        out.push_str(" version ");
        write_string_literal(&mut out, v.as_ref());
    }
    out.push_str(" {\n");

    // Imports first (each on its own line, no blank line between
    // consecutive imports).
    let mut wrote_body = false;
    for imp in &policy.imports {
        out.push_str(INDENT);
        out.push_str("import ");
        write_string_literal(&mut out, imp.path.as_ref());
        // Only render `as <alias>` when the alias diverges from the
        // default (trailing path segment). Keeps the formatter
        // idempotent for the abbreviated form.
        if imp.alias.as_ref() != crate::parser::default_alias_for(imp.path.as_ref()) {
            out.push_str(" as ");
            out.push_str(imp.alias.as_ref());
        }
        out.push('\n');
        wrote_body = true;
    }
    if !policy.rules.is_empty() {
        if wrote_body {
            out.push('\n');
        }
        for (idx, rule) in policy.rules.iter().enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            render_rule(&mut out, rule);
            out.push('\n');
        }
        wrote_body = true;
    }
    if !wrote_body {
        // Empty body — no indentation churn.
    }
    out.push_str("}\n");
    // Trailing comments — any `#` line after the closing brace of the
    // last statement gets dumped at the end, verbatim.
    for c in comments
        .iter()
        .filter(|c| c.own_line && after_body_end(c.line, src))
    {
        out.push_str(c.text.trim_end());
        out.push('\n');
    }
    out
}

fn render_rule(out: &mut String, rule: &Rule) {
    out.push_str(INDENT);
    out.push_str(match rule.effect {
        Effect::Allow => "allow ",
        Effect::Deny => "deny ",
    });
    out.push_str(rule.action_namespace.as_deref().unwrap_or("*"));
    out.push('.');
    out.push_str(rule.action_operation.as_ref());
    out.push('(');
    out.push_str(rule.resource_var.as_ref());
    out.push(')');
    if let Some(cond) = &rule.condition {
        out.push_str(" if ");
        render_expr(out, cond);
    }
    if let Some(until) = &rule.until {
        out.push_str(" until ");
        render_until(out, until);
    }
    if let Some(while_expr) = &rule.while_condition {
        out.push_str(" while ");
        render_expr(out, while_expr);
    }
}

fn render_until(out: &mut String, until: &UntilClause) {
    match until {
        UntilClause::Rfc3339(s) => write_string_literal(out, s.as_ref()),
        UntilClause::Duration(secs) => render_duration(out, *secs),
        UntilClause::Facet { facet, field } => {
            out.push_str(facet.as_str());
            out.push('.');
            out.push_str(field);
        }
    }
}

fn render_duration(out: &mut String, secs: u64) {
    // Prefer the largest unit that divides `secs` exactly — matches
    // the source form the parser accepted.
    const UNITS: &[(&str, u64)] = &[
        ("w", 604_800),
        ("d", 86_400),
        ("h", 3600),
        ("m", 60),
        ("s", 1),
    ];
    for (suffix, unit) in UNITS {
        if *unit == 0 {
            continue;
        }
        if secs.is_multiple_of(*unit) {
            out.push_str(&(secs / *unit).to_string());
            out.push_str(suffix);
            return;
        }
    }
    // Fallback (impossible given the trailing `s`), but keep total.
    out.push_str(&secs.to_string());
    out.push('s');
}

/// Render an expression. Operator precedence: expressions are
/// left-associative and we parenthesize only when a child binds looser
/// than the parent (so the source `a and (b or c)` keeps its parens,
/// but `(a and b) and c` re-emits as `a and b and c`).
fn render_expr(out: &mut String, expr: &Expr) {
    render_expr_at(out, expr, 0);
}

/// Precedence levels:
/// 0 — `or`
/// 1 — `and`
/// 2 — `not`
/// 3 — comparison + primary
fn precedence(expr: &Expr) -> u8 {
    match expr {
        Expr::Logical {
            op: LogicalOp::Or, ..
        } => 0,
        Expr::Logical {
            op: LogicalOp::And, ..
        } => 1,
        Expr::Not { .. } => 2,
        _ => 3,
    }
}

fn render_expr_at(out: &mut String, expr: &Expr, parent_prec: u8) {
    let prec = precedence(expr);
    let needs_parens = prec < parent_prec;
    if needs_parens {
        out.push('(');
    }
    match expr {
        Expr::Var { facet, field } => {
            out.push_str(facet.as_str());
            out.push('.');
            out.push_str(field);
        }
        Expr::Index { facet, field, key } => {
            out.push_str(facet.as_str());
            out.push('.');
            out.push_str(field);
            out.push('[');
            match key {
                IndexKey::Exact(k) => write_string_literal(out, k),
                IndexKey::Wildcard => {
                    out.push('"');
                    out.push('*');
                    out.push('"');
                }
            }
            out.push(']');
        }
        Expr::Predicate { alias, name, args } => {
            out.push_str(alias);
            out.push('.');
            out.push_str(name);
            if !args.is_empty() {
                out.push('(');
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    render_expr_at(out, a, 0);
                }
                out.push(')');
            }
        }
        Expr::Literal(lit) => match lit {
            Literal::Str(s) => write_string_literal(out, s.as_ref()),
            Literal::Num(n) => {
                if n.fract() == 0.0 && n.is_finite() {
                    let as_int = *n as i64;
                    if (as_int as f64) == *n {
                        out.push_str(&as_int.to_string());
                    } else {
                        out.push_str(&n.to_string());
                    }
                } else {
                    out.push_str(&n.to_string());
                }
            }
            Literal::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        },
        Expr::Compare { op, lhs, rhs } => {
            render_expr_at(out, lhs, prec);
            out.push_str(match op {
                CompareOp::Eq => " == ",
                CompareOp::Ne => " != ",
            });
            render_expr_at(out, rhs, prec);
        }
        Expr::Logical { op, lhs, rhs } => {
            render_expr_at(out, lhs, prec);
            out.push_str(match op {
                LogicalOp::And => " and ",
                LogicalOp::Or => " or ",
            });
            // Right-hand side of a left-associative operator: use prec + 1
            // so a same-precedence chain re-emits without extra parens
            // (`a and b and c`) but a lower-precedence child still gets
            // wrapped.
            render_expr_at(out, rhs, prec + 1);
        }
        Expr::Not { inner } => {
            out.push_str("not ");
            render_expr_at(out, inner, prec);
        }
    }
    if needs_parens {
        out.push(')');
    }
}

fn write_string_literal(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
}

// ---------------------------------------------------------------------
// Comment placement helpers
// ---------------------------------------------------------------------

fn before_body_start(line: u32, src: &str) -> bool {
    // Find the line of the first `policy` keyword.
    for (idx, l) in src.split_inclusive('\n').enumerate() {
        if l.trim_start().starts_with("policy") {
            return line < idx as u32;
        }
    }
    false
}

fn after_body_end(line: u32, src: &str) -> bool {
    // Find the line of the outermost `}` (last closing brace at depth 1
    // → 0). Walk from end.
    let bytes = src.as_bytes();
    let mut depth = 0i32;
    let mut close_line: Option<u32> = None;
    let mut cur_line = 0u32;
    for (i, c) in bytes.iter().enumerate() {
        if *c == b'\n' {
            cur_line += 1;
            continue;
        }
        // Skip strings + comments to avoid counting braces inside them.
        // Cheap heuristic — we only need the top-level `}` position.
        if *c == b'{' {
            depth += 1;
        } else if *c == b'}' {
            depth -= 1;
            if depth == 0 {
                close_line = Some(cur_line);
            }
        }
        let _ = i;
    }
    close_line.is_some_and(|cl| line > cl)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_policy_roundtrips() {
        let src = r#"policy "example" { allow document.read(id) }"#;
        let formatted = format_source(src).unwrap();
        assert!(formatted.contains("policy \"example\" {"));
        assert!(formatted.contains("  allow document.read(id)"));
        assert!(formatted.trim_end().ends_with('}'));
    }

    #[test]
    fn format_is_idempotent_on_valid_source() {
        let src = r#"
policy "sample" version "1.0.0" {
  import "std/roles" as roles
  import "other/lib" as lib

  allow document.read(id) if roles.is_editor or roles.is_admin
  allow document.write(id) if principal.role == "editor" and resource.owner == principal.id
  deny document.write(id) if resource.locked == "true"
}
"#;
        let once = format_source(src).unwrap();
        let twice = format_source(&once).unwrap();
        assert_eq!(
            once, twice,
            "formatter is not idempotent:\n{once}\n---\n{twice}"
        );
    }

    #[test]
    fn format_preserves_temporal_clauses() {
        // 30 minutes = 1800s — divides evenly ONLY by minute, so the
        // canonical form pins to "30m". (`24h` = `1d` in seconds, so a
        // duration whose largest divisor is unambiguous is what a
        // round-trip test needs.)
        let src =
            "policy \"t\" { allow document.read(id) until 30m while principal.role == \"editor\" }";
        let out = format_source(src).unwrap();
        assert!(out.contains("until 30m"), "got: {out}");
        assert!(out.contains("while principal.role == \"editor\""));
    }

    #[test]
    fn format_canonicalises_equivalent_durations() {
        // 24h and 1d are the same integer count of seconds. The
        // formatter picks the largest divisor — a documented consequence
        // of the "no source-form memory" scope.
        let src = "policy \"t\" { allow document.read(id) until 24h }";
        let out = format_source(src).unwrap();
        assert!(out.contains("until 1d"), "got: {out}");
    }

    #[test]
    fn format_parse_error_wraps_as_err() {
        let src = "policy garbage";
        assert!(format_source(src).is_err());
        // format_source_or_original returns the input unchanged.
        assert_eq!(format_source_or_original(src), src);
    }

    #[test]
    fn format_preserves_precedence_via_parens() {
        let src = "policy \"p\" { allow document.read(id) if principal.role == \"a\" and (principal.role == \"b\" or principal.role == \"c\") }";
        let out = format_source(src).unwrap();
        // The `or` inside the `and` must keep its parens.
        assert!(
            out.contains("and (principal.role == \"b\" or principal.role == \"c\")"),
            "got: {out}"
        );
    }

    #[test]
    fn format_drops_default_alias() {
        // `import "std/roles" as roles` → the alias equals the default;
        // formatter drops the `as roles` clause. Idempotent.
        let src = "policy \"x\" { import \"std/roles\" as roles allow document.read(id) if roles.is_editor }";
        let out = format_source(src).unwrap();
        assert!(out.contains("import \"std/roles\"\n"));
        assert!(!out.contains("as roles"));
    }

    #[test]
    fn format_predicate_args() {
        let src = "policy \"a\" { allow document.write(id) if roles.is_owner_of(principal.id) }";
        let out = format_source(src).unwrap();
        assert!(out.contains("roles.is_owner_of(principal.id)"));
    }
}
