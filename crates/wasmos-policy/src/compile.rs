//! Compile a parsed [`crate::ast::Policy`] to a
//! [`wasmos_auth::Authority`] list — the FortuneCookie grant shape per
//! [D-016](../../../docs/decisions.md#d-016).
//!
//! # What the compiler does
//!
//! - Each `allow` rule becomes one [`Authority`] whose:
//!   - `subject` = `"*"` (the concrete subject is bound by the
//!     authorization request at eval time — the runtime evaluator plugs
//!     in `request.principal.id` when computing the decision).
//!   - `resource` = the DSL's resource-variable name (e.g. `"id"`) as a
//!     placeholder; the runtime substitutes `request.resource` when
//!     matching. A future landing MAY compile in a concrete resource
//!     URI if the caller provided one. `"*"` when the source used the
//!     resource-slot wildcard (D-017 Phase-2).
//!   - `operation` = the DSL's action operation (e.g. `"read"` from
//!     `document.read`). `"*"` when the source used the operation-slot
//!     wildcard (D-017 Phase-2, e.g. `document.*(id)`).
//!   - `scope` = the DSL's action namespace when present (e.g.
//!     `"document"`); `None` for wildcard-namespace rules.
//!   - `issuer` = `"vela:policy-dsl"`.
//!   - `revocation_id` = `"<policy-name>#rule-<idx>"` — stable across
//!     re-compiles of the same source.
//!   - `caveats` = a single caveat under the key `vela:policy` whose
//!     value is the compiled expression (see [`encode_expr`]) — the
//!     runtime evaluator reads it back and evaluates it against the
//!     request. D-017 Phase-2 adds:
//!     - `vela:policy-until` — the source form of `until` (RFC3339
//!       string, `<n>s` duration, or facet access), so a downstream
//!       receiver that inspects the authority sees the caveat's intent.
//!     - `vela:policy-while` — the encoded `while` expression.
//! - Each `deny` rule becomes one [`Authority`] with the same
//!   `resource`/`operation`/`scope` shape plus a
//!   `vela:policy-effect = deny` caveat. The runtime's
//!   deny-overrides-allow precedence applies: a matching `deny` wins
//!   over a matching `allow` in the same policy.
//!
//! # Caveat expression encoding
//!
//! The compiled predicate is stored in the caveat value as a compact
//! prefix-form s-expression:
//!
//! ```text
//! (and (== (var principal role) (str "editor")) (== (var resource owner) (var principal id)))
//! ```
//!
//! Not a serialized `serde_json` blob — a bespoke encoding that stays
//! readable, is parse-able by a two-file program, and doesn't drag JSON
//! quoting rules into the caveat value. The runtime evaluator's decoder
//! lives in [`crate::runtime::decode_expr`].

use std::collections::HashSet;
use std::sync::Arc;

use wasmos_auth::{Authority, Caveat, DelegationConstraints};

use crate::ast::{CompareOp, Expr, IndexKey, Literal, LogicalOp, Policy, Rule, UntilClause};
use crate::parser::{parse, ParseError};
use crate::runtime::STD_ROLES_PATH;

/// The caveat key used to carry the compiled predicate. The runtime
/// looks for this exact key when evaluating an authority.
pub const CAVEAT_KEY_EXPR: &str = "vela:policy";
/// The caveat key used to tag deny rules. Presence of a value of
/// `"deny"` means the runtime treats this authority as a deny-override
/// against a matching allow.
pub const CAVEAT_KEY_EFFECT: &str = "vela:policy-effect";
/// The caveat key that surfaces the source form of the `until` clause
/// (D-017 Phase-2). Value is `"rfc3339:<literal>"` for RFC3339 strings,
/// `"duration:<seconds>"` for durations, or `"facet:<facet>.<field>"`
/// for facet-access forms.
pub const CAVEAT_KEY_UNTIL: &str = "vela:policy-until";
/// The caveat key that carries the encoded `while` predicate expression
/// (D-017 Phase-2). Same encoding as [`CAVEAT_KEY_EXPR`].
pub const CAVEAT_KEY_WHILE: &str = "vela:policy-while";

/// A compiled policy — the AST plus the emitted authorities.
///
/// The AST stays around because the runtime evaluator needs the
/// original predicate tree (it re-decodes the caveat string at eval
/// time, but keeping the tree avoids re-decoding on the hot path).
#[derive(Debug, Clone)]
pub struct Compiled {
    pub policy: Policy,
    /// One authority per rule, in source order. The runtime iterates
    /// this list to answer an [`AuthorizationRequest`].
    pub authorities: Vec<Authority>,
    /// Parallel to [`Self::authorities`]: the original AST predicate
    /// tree for each rule (or `None` when the rule had no `if`/`on`
    /// clause). Used by the runtime to skip decode on the hot path.
    pub predicates: Vec<Option<Expr>>,
}

/// Failure modes distinct from [`ParseError`]. D-017 Phase-2 adds
/// import-validation errors — a predicate reference must resolve to
/// one of the policy's declared imports.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CompileError {
    #[error("parse error: {0}")]
    Parse(#[from] ParseError),
    #[error(
        "duplicate import alias `{alias}` in policy `{policy}` — each import must bind a unique name"
    )]
    DuplicateImportAlias { policy: String, alias: String },
    #[error(
        "unknown predicate reference `{alias}.{name}` in policy `{policy}` — did you forget an `import \"...\" as {alias}` line?"
    )]
    UnknownPredicateAlias {
        policy: String,
        alias: String,
        name: String,
    },
}

/// Parse + compile a source string in one step.
pub fn compile(src: &str) -> Result<Compiled, CompileError> {
    let policy = parse(src)?;
    compile_ast(&policy)
}

/// Compile an already-parsed AST.
pub fn compile_ast(policy: &Policy) -> Result<Compiled, CompileError> {
    // Import-alias uniqueness — a duplicate `as roles` would silently
    // shadow at eval time and confuse authors.
    let mut alias_set: HashSet<&str> = HashSet::new();
    for import in &policy.imports {
        if !alias_set.insert(import.alias.as_ref()) {
            return Err(CompileError::DuplicateImportAlias {
                policy: policy.name.as_ref().to_string(),
                alias: import.alias.as_ref().to_string(),
            });
        }
    }
    // Predicate references must resolve to a declared import. The
    // built-in `std/roles` alias `roles` is auto-provided even when the
    // author didn't `import "std/roles"` explicitly — this matches
    // scripting-language ergonomics ("stdlib is always in scope").
    let mut allowed_aliases: HashSet<String> =
        policy.imports.iter().map(|i| i.alias.to_string()).collect();
    allowed_aliases.insert(default_alias_for_stdlib().to_string());
    for rule in &policy.rules {
        if let Some(cond) = &rule.condition {
            validate_predicate_refs(cond, &allowed_aliases, &policy.name)?;
        }
        if let Some(cond) = &rule.while_condition {
            validate_predicate_refs(cond, &allowed_aliases, &policy.name)?;
        }
    }

    let mut authorities = Vec::with_capacity(policy.rules.len());
    let mut predicates = Vec::with_capacity(policy.rules.len());
    for (idx, rule) in policy.rules.iter().enumerate() {
        authorities.push(compile_rule(&policy.name, idx, rule));
        predicates.push(rule.condition.clone());
    }
    Ok(Compiled {
        policy: policy.clone(),
        authorities,
        predicates,
    })
}

fn compile_rule(policy_name: &str, idx: usize, rule: &Rule) -> Authority {
    let scope: Option<Arc<str>> = rule.action_namespace.clone();

    let mut caveats: Vec<Caveat> = Vec::new();
    if let Some(cond) = &rule.condition {
        caveats.push(Caveat {
            key: Arc::from(CAVEAT_KEY_EXPR),
            value: Arc::from(encode_expr(cond)),
        });
    }
    if let Some(until) = &rule.until {
        caveats.push(Caveat {
            key: Arc::from(CAVEAT_KEY_UNTIL),
            value: Arc::from(encode_until(until)),
        });
    }
    if let Some(while_expr) = &rule.while_condition {
        caveats.push(Caveat {
            key: Arc::from(CAVEAT_KEY_WHILE),
            value: Arc::from(encode_expr(while_expr)),
        });
    }
    if matches!(rule.effect, crate::ast::Effect::Deny) {
        caveats.push(Caveat {
            key: Arc::from(CAVEAT_KEY_EFFECT),
            value: Arc::from("deny"),
        });
    }

    Authority {
        subject: Arc::from("*"),
        resource: rule.resource_var.clone(),
        operation: rule.action_operation.clone(),
        scope,
        expires_at: None,
        delegation_constraints: DelegationConstraints::permissive(),
        issuer: Arc::from("vela:policy-dsl"),
        audience: None,
        revocation_id: Arc::from(format!("{policy_name}#rule-{idx}")),
        provenance: Some(Arc::from(format!("wasmos-policy compile of {policy_name}"))),
        caveats,
    }
}

fn validate_predicate_refs(
    expr: &Expr,
    allowed_aliases: &HashSet<String>,
    policy_name: &Arc<str>,
) -> Result<(), CompileError> {
    match expr {
        Expr::Predicate { alias, name, args } => {
            if !allowed_aliases.contains(alias.as_ref()) {
                return Err(CompileError::UnknownPredicateAlias {
                    policy: policy_name.as_ref().to_string(),
                    alias: alias.as_ref().to_string(),
                    name: name.as_ref().to_string(),
                });
            }
            for a in args {
                validate_predicate_refs(a, allowed_aliases, policy_name)?;
            }
        }
        Expr::Compare { lhs, rhs, .. } | Expr::Logical { lhs, rhs, .. } => {
            validate_predicate_refs(lhs, allowed_aliases, policy_name)?;
            validate_predicate_refs(rhs, allowed_aliases, policy_name)?;
        }
        Expr::Not { inner } => {
            validate_predicate_refs(inner, allowed_aliases, policy_name)?;
        }
        Expr::Var { .. } | Expr::Index { .. } | Expr::Literal(_) => {}
    }
    Ok(())
}

/// The alias the runtime auto-provides for the built-in `std/roles`
/// library. Kept in sync with [`crate::runtime::STD_ROLES_PATH`]'s
/// trailing segment.
fn default_alias_for_stdlib() -> &'static str {
    // STD_ROLES_PATH is "std/roles" — trailing segment "roles" is the
    // canonical alias.
    debug_assert_eq!(STD_ROLES_PATH, "std/roles");
    "roles"
}

// ---------------------------------------------------------------------
// Expression encode
// ---------------------------------------------------------------------

/// Encode an [`Expr`] into the caveat-value expression string described
/// in the module doc. The output is a prefix-form s-expression using
/// only `(`, `)`, whitespace, keywords, and quoted strings for string
/// literals — no JSON, no BOM, no length-prefix framing.
#[must_use]
pub fn encode_expr(expr: &Expr) -> String {
    let mut out = String::new();
    write_expr(&mut out, expr);
    out
}

/// Encode an [`UntilClause`] into the caveat-value form documented on
/// [`CAVEAT_KEY_UNTIL`].
#[must_use]
pub fn encode_until(until: &UntilClause) -> String {
    match until {
        UntilClause::Rfc3339(s) => format!("rfc3339:{s}"),
        UntilClause::Duration(secs) => format!("duration:{secs}"),
        UntilClause::Facet { facet, field } => format!("facet:{}.{field}", facet.as_str()),
    }
}

fn write_expr(out: &mut String, expr: &Expr) {
    match expr {
        Expr::Var { facet, field } => {
            out.push('(');
            out.push_str("var ");
            out.push_str(facet.as_str());
            out.push(' ');
            out.push_str(field);
            out.push(')');
        }
        Expr::Predicate { alias, name, args } => {
            out.push('(');
            out.push_str("pred ");
            out.push_str(alias);
            out.push(' ');
            out.push_str(name);
            // D-017 Phase-3: predicate args ride the caveat wire in
            // source order so a downstream FortuneCookie-shape verifier
            // that receives the authority can re-evaluate them without
            // the compiler in scope. Zero-arg calls emit no trailing
            // block, keeping the Phase-2 encoding byte-identical.
            for arg in args {
                out.push(' ');
                write_expr(out, arg);
            }
            out.push(')');
        }
        Expr::Index { facet, field, key } => {
            // D-017 Phase-3: `(idx <facet> <field> "<key>")` for exact
            // and `(idxw <facet> <field>)` for wildcard so the two
            // forms are unambiguous at decode time. The exact-`"*"`
            // string cannot round-trip — it parses as wildcard by
            // design (documented in the crate README).
            out.push('(');
            match key {
                IndexKey::Exact(k) => {
                    out.push_str("idx ");
                    out.push_str(facet.as_str());
                    out.push(' ');
                    out.push_str(field);
                    out.push(' ');
                    write_string_literal(out, k);
                }
                IndexKey::Wildcard => {
                    out.push_str("idxw ");
                    out.push_str(facet.as_str());
                    out.push(' ');
                    out.push_str(field);
                }
            }
            out.push(')');
        }
        Expr::Literal(lit) => match lit {
            Literal::Str(s) => {
                out.push('(');
                out.push_str("str ");
                write_string_literal(out, s);
                out.push(')');
            }
            Literal::Num(n) => {
                out.push('(');
                out.push_str("num ");
                // Emit numbers in a canonical Rust `f64` debug form so
                // integers round-trip as integers (`42` not `42.0`
                // when the value IS integer).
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
                out.push(')');
            }
            Literal::Bool(b) => {
                out.push('(');
                out.push_str("bool ");
                out.push_str(if *b { "true" } else { "false" });
                out.push(')');
            }
        },
        Expr::Compare { op, lhs, rhs } => {
            out.push('(');
            out.push_str(match op {
                CompareOp::Eq => "==",
                CompareOp::Ne => "!=",
            });
            out.push(' ');
            write_expr(out, lhs);
            out.push(' ');
            write_expr(out, rhs);
            out.push(')');
        }
        Expr::Logical { op, lhs, rhs } => {
            out.push('(');
            out.push_str(match op {
                LogicalOp::And => "and",
                LogicalOp::Or => "or",
            });
            out.push(' ');
            write_expr(out, lhs);
            out.push(' ');
            write_expr(out, rhs);
            out.push(')');
        }
        Expr::Not { inner } => {
            out.push('(');
            out.push_str("not ");
            write_expr(out, inner);
            out.push(')');
        }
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
