//! Pure analyses feeding the LSP methods.
//!
//! Each analysis takes a source string (plus, where relevant, a
//! cursor position or a resolver for imports) and returns LSP-ready
//! payloads. The [`crate::backend::Backend`] type owns document state
//! and async plumbing; this module owns the logic and stays
//! synchronously testable without a `tokio` context.
//!
//! # Layout
//!
//! - [`diagnostics_for`] — parse + compile the buffer; emit LSP
//!   [`Diagnostic`]s for parser + compiler errors, plus a curated set
//!   of `Warning`-severity lints (unused imports, orphan denys).
//! - [`completions_at`] — statement-position keyword completion + facet
//!   field completion after a `principal.` / `resource.` / `action.`
//!   / `context.` prefix + import-alias predicate completion.
//! - [`hover_for`] — for a cursor position inside a rule, render the
//!   compiled `Authority` as a fenced JSON code block.
//! - [`goto_definition`] — resolve a `<alias>.<name>` reference on a
//!   line to the matching `import` line (or the imported peer file if
//!   the alias points at one).

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use tower_lsp::lsp_types::{
    CompletionItem, CompletionItemKind, Diagnostic, DiagnosticSeverity, Documentation, Hover,
    HoverContents, InsertTextFormat, Location, MarkupContent, MarkupKind, Position, Range, Url,
};
use wasmos_policy::{
    ast::{Expr, Facet},
    compile, CompileError, Effect, ParseError, Rule,
};

/// The four keyword facets. Kept as a module constant so completion +
/// syntax highlighting stay in lockstep.
pub const FACET_NAMES: &[&str] = &["principal", "resource", "action", "context"];

/// The known field names per facet. This is a **display-time hint**
/// list — the runtime accepts any field name, so completing an unknown
/// field is legal (it just returns `Value::Missing`). We surface the
/// ones the built-in evaluator interprets specially so authors
/// discover them, and mark them so the editor can render docs.
#[must_use]
pub fn facet_fields(facet: Facet) -> &'static [FacetField] {
    match facet {
        Facet::Principal => &[
            FacetField { name: "id", doc: "The principal's opaque identifier — request.principal.id." },
            FacetField { name: "kind", doc: "One of `human-user` / `service` / `device` / `application` / `workload` / `delegated-agent`." },
            FacetField { name: "issuer", doc: "The identity provider that vouched for this principal." },
            FacetField { name: "role", doc: "Convention key — populated by the caller via a `role` claim, or by the context." },
        ],
        Facet::Resource => &[
            FacetField { name: "id", doc: "The resource URI on the request." },
            FacetField { name: "owner", doc: "Convention key — populated via `resource.owner` in the request context." },
            FacetField { name: "locked", doc: "Convention key — populated via `resource.locked` in the request context." },
        ],
        Facet::Action => &[
            FacetField { name: "name", doc: "The dotted action name on the request (e.g. `document.read`)." },
        ],
        Facet::Context => &[
            FacetField { name: "expiry", doc: "Convention key — RFC3339 UTC deadline for the request." },
        ],
    }
}

/// One entry in the facet-field completion table.
#[derive(Debug, Clone, Copy)]
pub struct FacetField {
    pub name: &'static str,
    pub doc: &'static str,
}

/// Keywords legal at the start of a statement inside a policy body.
pub const STATEMENT_KEYWORDS: &[&str] = &["allow", "deny", "import"];

/// Keywords legal inside a rule's condition.
pub const EXPR_KEYWORDS: &[&str] = &["and", "or", "not", "if", "on", "until", "while"];

// ---------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------

/// Compute LSP diagnostics for the buffer. Never fails — parse +
/// compile errors turn into `Error`-severity diagnostics; suspicious
/// shapes turn into `Warning`s.
#[must_use]
pub fn diagnostics_for(src: &str) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    match compile(src) {
        Ok(compiled) => {
            append_warnings(&mut out, &compiled, src);
        }
        Err(err) => {
            out.push(diagnostic_from_error(&err, src));
            // Even on a hard error, walk the AST if we managed to
            // parse it — surfaces additional warnings for shapes the
            // compile stage couldn't get to.
            if let CompileError::Parse(_) = err {
                // parser died; no AST to walk.
            } else if let Ok(policy) = wasmos_policy::parse(src) {
                let compiled = wasmos_policy::compile::compile_ast(&policy).ok();
                if let Some(c) = compiled {
                    append_warnings(&mut out, &c, src);
                }
            }
        }
    }
    out
}

/// Convert a [`ParseError`] or [`CompileError`] into an LSP
/// diagnostic. Compiler errors that don't carry a position (e.g.
/// import-alias duplicates) target the first character of the
/// offending name in the source when we can find it — otherwise line 1
/// column 1.
fn diagnostic_from_error(err: &CompileError, src: &str) -> Diagnostic {
    match err {
        CompileError::Parse(ParseError { position, message }) => {
            let range = single_char_range(position.line, position.column, src);
            Diagnostic {
                range,
                severity: Some(DiagnosticSeverity::ERROR),
                code: None,
                code_description: None,
                source: Some("wasmos-policy".to_string()),
                message: message.clone(),
                related_information: None,
                tags: None,
                data: None,
            }
        }
        CompileError::DuplicateImportAlias { alias, .. } => {
            let range = locate_import_alias(src, alias).unwrap_or_else(default_range);
            Diagnostic {
                range,
                severity: Some(DiagnosticSeverity::ERROR),
                code: None,
                code_description: None,
                source: Some("wasmos-policy".to_string()),
                message: err.to_string(),
                related_information: None,
                tags: None,
                data: None,
            }
        }
        CompileError::UnknownPredicateAlias { alias, name, .. } => {
            let needle = format!("{alias}.{name}");
            let range = locate_needle(src, &needle).unwrap_or_else(default_range);
            Diagnostic {
                range,
                severity: Some(DiagnosticSeverity::ERROR),
                code: None,
                code_description: None,
                source: Some("wasmos-policy".to_string()),
                message: err.to_string(),
                related_information: None,
                tags: None,
                data: None,
            }
        }
    }
}

/// Walk the compiled policy for shapes worth flagging as warnings.
/// The list stays small on purpose — an LSP that fires warnings on
/// every stylistic quibble trains authors to ignore the panel.
fn append_warnings(out: &mut Vec<Diagnostic>, compiled: &wasmos_policy::Compiled, src: &str) {
    // Unused imports — declared but never referenced.
    let mut used: HashSet<String> = HashSet::new();
    for rule in &compiled.policy.rules {
        if let Some(cond) = &rule.condition {
            collect_predicate_aliases(cond, &mut used);
        }
        if let Some(cond) = &rule.while_condition {
            collect_predicate_aliases(cond, &mut used);
        }
    }
    for imp in &compiled.policy.imports {
        if !used.contains(imp.alias.as_ref()) {
            let range = locate_import_alias(src, &imp.alias).unwrap_or_else(default_range);
            out.push(Diagnostic {
                range,
                severity: Some(DiagnosticSeverity::WARNING),
                code: None,
                code_description: None,
                source: Some("wasmos-policy".to_string()),
                message: format!(
                    "unused import alias `{}` — no rule references `{}.<predicate>`",
                    imp.alias, imp.alias
                ),
                related_information: None,
                tags: None,
                data: None,
            });
        }
    }

    // Orphan denys — a `deny` on an (action, operation) with no matching
    // `allow` above it is a suspicious shape (deny-overrides-allow only
    // matters when there IS an allow to override). We surface the deny
    // rules whose exact (namespace, operation) pair is never allowed.
    let allowed_pairs: HashSet<(Option<Arc<str>>, Arc<str>)> = compiled
        .policy
        .rules
        .iter()
        .filter(|r| matches!(r.effect, Effect::Allow))
        .map(|r| (r.action_namespace.clone(), r.action_operation.clone()))
        .collect();
    for (idx, rule) in compiled.policy.rules.iter().enumerate() {
        if !matches!(rule.effect, Effect::Deny) {
            continue;
        }
        let pair = (rule.action_namespace.clone(), rule.action_operation.clone());
        if !allowed_pairs.contains(&pair) {
            let range = locate_rule_effect(src, idx, "deny").unwrap_or_else(default_range);
            let action_desc = format_action(rule);
            out.push(Diagnostic {
                range,
                severity: Some(DiagnosticSeverity::WARNING),
                code: None,
                code_description: None,
                source: Some("wasmos-policy".to_string()),
                message: format!(
                    "orphan `deny` — no `allow` rule matches `{action_desc}`; the deny cannot override anything (fail-closed default already denies unmatched requests)"
                ),
                related_information: None,
                tags: None,
                data: None,
            });
        }
    }
}

fn collect_predicate_aliases(expr: &Expr, out: &mut HashSet<String>) {
    match expr {
        Expr::Predicate { alias, args, .. } => {
            out.insert(alias.as_ref().to_string());
            for arg in args {
                collect_predicate_aliases(arg, out);
            }
        }
        Expr::Logical { lhs, rhs, .. } | Expr::Compare { lhs, rhs, .. } => {
            collect_predicate_aliases(lhs, out);
            collect_predicate_aliases(rhs, out);
        }
        Expr::Not { inner } => collect_predicate_aliases(inner, out),
        Expr::Var { .. } | Expr::Literal(_) | Expr::Index { .. } => {}
    }
}

fn format_action(rule: &Rule) -> String {
    let ns = rule.action_namespace.as_deref().unwrap_or("*");
    format!("{}.{}({})", ns, rule.action_operation, rule.resource_var)
}

// ---------------------------------------------------------------------
// Completion
// ---------------------------------------------------------------------

/// Compute completion candidates for a cursor position.
///
/// Heuristic (deliberately simple — the DSL is small):
///
/// - Just after a `principal.` / `resource.` / `action.` / `context.`
///   prefix → the field-name completions for that facet.
/// - Just after an `import "…" as <alias>.` prefix where `<alias>` is
///   a declared import → predicate-name completions from the runtime
///   library (currently only the built-in `std/roles`; a Phase-4
///   extension will register externally-provided libraries).
/// - Immediately after `allow` / `deny` → `<namespace>.<operation>(<var>)`
///   snippet.
/// - Statement position inside a policy body → `allow` / `deny` /
///   `import` keyword completions.
/// - Inside a condition expression → `and` / `or` / `not` /
///   facet-root completions.
#[must_use]
pub fn completions_at(src: &str, position: Position) -> Vec<CompletionItem> {
    let ctx = classify_cursor(src, position);
    match ctx {
        CursorContext::FacetField(facet) => facet_field_items(facet),
        CursorContext::PredicateName(alias) => predicate_name_items(&alias),
        CursorContext::AfterEffect => vec![action_spec_snippet()],
        CursorContext::StatementStart => {
            keyword_items(STATEMENT_KEYWORDS, CompletionItemKind::KEYWORD)
        }
        CursorContext::Expression => {
            let mut items = keyword_items(EXPR_KEYWORDS, CompletionItemKind::KEYWORD);
            items.extend(facet_root_items());
            items
        }
        CursorContext::Unknown => Vec::new(),
    }
}

fn keyword_items(keywords: &[&str], kind: CompletionItemKind) -> Vec<CompletionItem> {
    keywords
        .iter()
        .map(|k| CompletionItem {
            label: (*k).to_string(),
            kind: Some(kind),
            ..CompletionItem::default()
        })
        .collect()
}

fn facet_field_items(facet: Facet) -> Vec<CompletionItem> {
    facet_fields(facet)
        .iter()
        .map(|f| CompletionItem {
            label: f.name.to_string(),
            kind: Some(CompletionItemKind::FIELD),
            detail: Some(format!("{}.{}", facet.as_str(), f.name)),
            documentation: Some(Documentation::MarkupContent(MarkupContent {
                kind: MarkupKind::Markdown,
                value: f.doc.to_string(),
            })),
            ..CompletionItem::default()
        })
        .collect()
}

fn facet_root_items() -> Vec<CompletionItem> {
    FACET_NAMES
        .iter()
        .map(|f| CompletionItem {
            label: (*f).to_string(),
            kind: Some(CompletionItemKind::CLASS),
            detail: Some(format!("wasmos-policy facet: {f}")),
            ..CompletionItem::default()
        })
        .collect()
}

fn predicate_name_items(alias: &str) -> Vec<CompletionItem> {
    // Phase-3 auto-suggests the built-in std/roles library — that's
    // what the runtime bundles by default. External libraries plug in
    // via `PolicyProvider::with_predicate_library` and aren't
    // introspectable from an LSP-only surface.
    let std_roles = ["is_editor", "is_admin", "is_owner"];
    // Also complete predicate NAMES the alias might match — in Phase-3
    // we only know about `roles`/`std/roles` names; other aliases get
    // an empty list (an editor extension may layer in richer sources).
    if alias == "roles" || alias == "std/roles" {
        std_roles
            .iter()
            .map(|n| CompletionItem {
                label: (*n).to_string(),
                kind: Some(CompletionItemKind::FUNCTION),
                detail: Some(format!("std/roles::{n}")),
                ..CompletionItem::default()
            })
            .collect()
    } else {
        Vec::new()
    }
}

fn action_spec_snippet() -> CompletionItem {
    CompletionItem {
        label: "<ns>.<op>(<var>)".to_string(),
        kind: Some(CompletionItemKind::SNIPPET),
        detail: Some("Action spec — namespace.operation(resource-var)".to_string()),
        insert_text: Some("${1:document}.${2:read}(${3:id})".to_string()),
        insert_text_format: Some(InsertTextFormat::SNIPPET),
        ..CompletionItem::default()
    }
}

/// Where the cursor sits within a policy source. Small enum drives
/// the completion dispatch table above.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CursorContext {
    /// Just after `<facet>.` — complete field names.
    FacetField(Facet),
    /// Just after `<alias>.` where `<alias>` is an imported (or
    /// built-in) predicate library — complete predicate names.
    PredicateName(String),
    /// Just after an `allow` / `deny` — offer the action-spec snippet.
    AfterEffect,
    /// At the start of a statement (either the first non-whitespace
    /// after `{` or after a newline inside the body) — offer statement
    /// keywords.
    StatementStart,
    /// Inside a rule's condition expression — offer expr keywords +
    /// facet roots.
    Expression,
    /// Anywhere we can't classify — return an empty list.
    Unknown,
}

/// Classify the cursor position against the source. Line + column are
/// LSP zero-based; column is a UTF-16 offset per LSP but the DSL is
/// ASCII-only in every character class the parser accepts, so `char`
/// arithmetic is safe here.
#[must_use]
pub fn classify_cursor(src: &str, position: Position) -> CursorContext {
    let line_text = nth_line(src, position.line as usize).unwrap_or("");
    let up_to_cursor = clip_line_at(line_text, position.character as usize);

    // 1. `<facet>.` prefix — the strongest signal; check first.
    if let Some(facet) = ends_with_facet_dot(up_to_cursor) {
        return CursorContext::FacetField(facet);
    }
    // 2. `<alias>.` prefix for a known predicate alias.
    if let Some(alias) = ends_with_predicate_alias_dot(src, up_to_cursor) {
        return CursorContext::PredicateName(alias);
    }
    // 3. Just after an `allow` / `deny` — the next lex token is the
    //    namespace, so offer the snippet.
    let trimmed = up_to_cursor.trim_end();
    if trimmed.ends_with("allow") || trimmed.ends_with("deny") {
        // Guard against `disallow` / `disdeny` — require preceding
        // whitespace or start-of-line.
        let cut = trimmed.len();
        let prev = trimmed
            .as_bytes()
            .get(cut.wrapping_sub(6))
            .copied()
            .unwrap_or(b' ');
        if !is_ident_continuation(prev) {
            return CursorContext::AfterEffect;
        }
    }
    // 4. Inside an expression? Look for the nearest `if` / `on` /
    //    `while` earlier on the same line (or a prior line under the
    //    same rule) — cheap heuristic. `until` also puts us in
    //    expression-adjacent territory but its grammar is narrower;
    //    the keyword offer is still safe.
    if line_contains_expr_marker(src, position.line as usize, position.character as usize) {
        return CursorContext::Expression;
    }
    // 5. Fallback: if we're inside a `{ … }` block, treat as statement
    //    position.
    if inside_policy_body(src, position) {
        return CursorContext::StatementStart;
    }
    CursorContext::Unknown
}

fn ends_with_facet_dot(prefix: &str) -> Option<Facet> {
    for facet_name in FACET_NAMES {
        let mut needle = String::with_capacity(facet_name.len() + 1);
        needle.push_str(facet_name);
        needle.push('.');
        if prefix.ends_with(&needle) {
            let facet = match *facet_name {
                "principal" => Facet::Principal,
                "resource" => Facet::Resource,
                "action" => Facet::Action,
                "context" => Facet::Context,
                _ => unreachable!(),
            };
            // Ensure not `xprincipal.` — the char before the facet
            // name must not be an ident continuation.
            let start = prefix.len() - needle.len();
            let prev = prefix.as_bytes().get(start.wrapping_sub(1)).copied();
            if let Some(b) = prev {
                if is_ident_continuation(b) {
                    return None;
                }
            }
            return Some(facet);
        }
    }
    None
}

fn ends_with_predicate_alias_dot(src: &str, prefix: &str) -> Option<String> {
    // Grab the trailing "<ident>." from the prefix, then check whether
    // that ident is a declared import alias in the policy source.
    let trimmed = prefix;
    if !trimmed.ends_with('.') {
        return None;
    }
    let body = &trimmed[..trimmed.len() - 1];
    let ident_start = body
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .map_or(0, |i| i + 1);
    let ident = &body[ident_start..];
    if ident.is_empty() {
        return None;
    }
    // Facets are handled separately — don't shadow them.
    if FACET_NAMES.contains(&ident) {
        return None;
    }
    // Collect declared aliases from the whole source (cheap — the file
    // is small); include the auto-provided `roles` stdlib alias.
    let aliases = declared_aliases(src);
    if aliases.contains(ident) || ident == "roles" {
        Some(ident.to_string())
    } else {
        None
    }
}

fn declared_aliases(src: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Ok(policy) = wasmos_policy::parse(src) {
        for imp in &policy.imports {
            out.insert(imp.alias.as_ref().to_string());
        }
    }
    out
}

fn is_ident_continuation(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn line_contains_expr_marker(src: &str, line: usize, col: usize) -> bool {
    let Some(line_text) = nth_line(src, line) else {
        return false;
    };
    let cut = clip_line_at(line_text, col);
    // Look for an `if` / `on` / `while` / `and` / `or` / `not` /
    // `until` earlier on this line, followed by non-empty text.
    for marker in EXPR_KEYWORDS {
        if let Some(pos) = cut.find(marker) {
            // Word-boundary check.
            let before = cut
                .as_bytes()
                .get(pos.wrapping_sub(1))
                .copied()
                .unwrap_or(b' ');
            let after = cut
                .as_bytes()
                .get(pos + marker.len())
                .copied()
                .unwrap_or(b' ');
            if !is_ident_continuation(before) && !is_ident_continuation(after) {
                return true;
            }
        }
    }
    false
}

fn inside_policy_body(src: &str, position: Position) -> bool {
    // Count braces up to the cursor.
    let idx = position_to_byte_offset(src, position);
    let head = &src[..idx.min(src.len())];
    let mut depth = 0i32;
    let mut in_string = false;
    let mut in_comment = false;
    for c in head.chars() {
        if in_comment {
            if c == '\n' {
                in_comment = false;
            }
            continue;
        }
        if in_string {
            if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '#' => in_comment = true,
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
    }
    depth > 0
}

fn position_to_byte_offset(src: &str, position: Position) -> usize {
    let mut line = 0u32;
    let mut col = 0u32;
    for (idx, c) in src.char_indices() {
        if line == position.line && col == position.character {
            return idx;
        }
        if c == '\n' {
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    src.len()
}

fn nth_line(src: &str, n: usize) -> Option<&str> {
    src.split_inclusive('\n')
        .nth(n)
        .map(|s| s.trim_end_matches('\n'))
}

fn clip_line_at(line_text: &str, col: usize) -> &str {
    let end = line_text
        .char_indices()
        .nth(col)
        .map_or(line_text.len(), |(i, _)| i);
    &line_text[..end]
}

// ---------------------------------------------------------------------
// Hover
// ---------------------------------------------------------------------

/// For a cursor position, return the compiled `Authority` for the rule
/// under it — rendered as a fenced JSON code block. Returns `None`
/// when the cursor is outside any rule or the source doesn't parse
/// (in which case diagnostics already cover the miss).
#[must_use]
pub fn hover_for(src: &str, position: Position) -> Option<Hover> {
    let compiled = compile(src).ok()?;
    let rule_idx = rule_index_at_position(src, position)?;
    let authority = compiled.authorities.get(rule_idx)?;
    let json = serde_json::to_string_pretty(authority).ok()?;
    let value = format!("**Compiled `Authority` for rule #{rule_idx}**\n\n```json\n{json}\n```");
    Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value,
        }),
        range: None,
    })
}

/// Find the rule the cursor sits inside. Simple heuristic: scan the
/// source for `allow` / `deny` starts, pick the last one whose start
/// line is `<=` the cursor line and whose enclosing statement extends
/// through the cursor. Ties resolved by picking the closest previous
/// rule.
fn rule_index_at_position(src: &str, position: Position) -> Option<usize> {
    let policy = wasmos_policy::parse(src).ok()?;
    if policy.rules.is_empty() {
        return None;
    }
    // Walk the source token-wise, tracking rule boundaries by counting
    // `allow` / `deny` keywords at the top of a rule. We rely on the
    // parser having accepted the source — so the count of rules found
    // here matches `policy.rules.len()`.
    let mut rule_starts: Vec<usize> = Vec::new();
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut in_string = false;
    let mut in_comment = false;
    let mut brace_depth = 0i32;
    while i < bytes.len() {
        let c = bytes[i];
        if in_comment {
            if c == b'\n' {
                in_comment = false;
            }
            i += 1;
            continue;
        }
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
        match c {
            b'#' => {
                in_comment = true;
                i += 1;
                continue;
            }
            b'"' => {
                in_string = true;
                i += 1;
                continue;
            }
            b'{' => {
                brace_depth += 1;
                i += 1;
                continue;
            }
            b'}' => {
                brace_depth -= 1;
                i += 1;
                continue;
            }
            _ => {}
        }
        if brace_depth < 1 {
            i += 1;
            continue;
        }
        // Look for `allow` / `deny` word at this position.
        if starts_with_word(bytes, i, b"allow") {
            rule_starts.push(byte_to_position_line(src, i));
            i += 5;
            continue;
        }
        if starts_with_word(bytes, i, b"deny") {
            rule_starts.push(byte_to_position_line(src, i));
            i += 4;
            continue;
        }
        i += 1;
    }
    if rule_starts.len() != policy.rules.len() {
        // Fell out of sync (rare, e.g. a `deny` inside a string that
        // slipped past the parser). Fall back to a best-effort match.
        // We still try to pick the last rule whose start line ≤ cursor.
    }
    // Pick the rule whose start line is the greatest one ≤ cursor line.
    let cursor_line = position.line as usize;
    let mut chosen: Option<usize> = None;
    for (idx, start_line) in rule_starts.iter().enumerate() {
        if *start_line <= cursor_line {
            chosen = Some(idx);
        } else {
            break;
        }
    }
    chosen.filter(|&idx| idx < policy.rules.len())
}

fn starts_with_word(bytes: &[u8], i: usize, word: &[u8]) -> bool {
    if i + word.len() > bytes.len() {
        return false;
    }
    if &bytes[i..i + word.len()] != word {
        return false;
    }
    // Word-boundary before.
    let prev = if i == 0 { b' ' } else { bytes[i - 1] };
    if is_ident_continuation(prev) {
        return false;
    }
    // Word-boundary after.
    let after = bytes.get(i + word.len()).copied().unwrap_or(b' ');
    if is_ident_continuation(after) {
        return false;
    }
    true
}

fn byte_to_position_line(src: &str, byte_idx: usize) -> usize {
    src[..byte_idx.min(src.len())]
        .bytes()
        .filter(|b| *b == b'\n')
        .count()
}

// ---------------------------------------------------------------------
// Go-to-definition
// ---------------------------------------------------------------------

/// Resolve go-to-definition for a token at the cursor.
///
/// The [`ImportResolver`] parameter feeds in cross-file lookup —
/// production callers plumb through the document store; tests can
/// pass a synthetic resolver over in-memory fixtures.
///
/// Returns `None` when the cursor isn't on an alias-scoped identifier
/// (`<alias>.<name>`), when the alias isn't declared, or when the
/// resolver couldn't turn the import path into a target.
#[must_use]
pub fn goto_definition<R>(src: &str, position: Position, resolver: &R) -> Option<Location>
where
    R: ImportResolver,
{
    let policy = wasmos_policy::parse(src).ok()?;
    let (alias, _name) = token_at_alias_reference(src, position)?;
    // Find the import line that binds `alias`.
    let matching_import = policy
        .imports
        .iter()
        .find(|imp| imp.alias.as_ref() == alias);
    let import = matching_import?;
    // Ask the resolver for a target — if it can locate the imported
    // file, we jump to its `policy "…" { … }` header (a stable
    // definition site the author expects to see).
    if let Some(target) = resolver.resolve(&import.path) {
        return Some(target);
    }
    // Fallback: jump to the `import` line in the current document.
    resolver.self_position_of_import(&import.path, &import.alias)
}

/// Interface the go-to-definition analysis calls into. Two methods:
/// resolve an imported path to an external location, and (as a
/// fallback when the imported file can't be found on disk) return the
/// location of the `import` line in the current buffer.
///
/// The [`crate::backend::Backend`] implementation uses the document
/// store; tests implement `ImportResolver` inline for fixtures.
pub trait ImportResolver {
    fn resolve(&self, path: &str) -> Option<Location>;
    fn self_position_of_import(&self, path: &str, alias: &str) -> Option<Location>;
}

/// Simple resolver for tests + one-file scenarios — returns `None`
/// for the resolved-target case and pins the fallback to a computed
/// range on `import_line_locator`.
pub struct SelfResolver<'a> {
    pub src: &'a str,
    pub uri: Url,
}

impl ImportResolver for SelfResolver<'_> {
    fn resolve(&self, _path: &str) -> Option<Location> {
        None
    }

    fn self_position_of_import(&self, _path: &str, alias: &str) -> Option<Location> {
        let range = locate_import_alias(self.src, alias)?;
        Some(Location {
            uri: self.uri.clone(),
            range,
        })
    }
}

/// Return `(alias, name)` when the cursor sits on the `<alias>` or
/// `<name>` part of an `<alias>.<name>` reference. Facet references
/// (`principal.role`) return `None` — those aren't imports.
fn token_at_alias_reference(src: &str, position: Position) -> Option<(String, String)> {
    let line = nth_line(src, position.line as usize)?;
    let col = position.character as usize;
    // Find the token boundaries around the cursor column.
    let bytes = line.as_bytes();
    // Slide left to token start.
    let mut start = col.min(bytes.len());
    while start > 0 && is_ident_continuation(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = col.min(bytes.len());
    while end < bytes.len() && is_ident_continuation(bytes[end]) {
        end += 1;
    }
    let ident = std::str::from_utf8(&bytes[start..end]).ok()?;
    if ident.is_empty() {
        return None;
    }
    // Determine whether the cursor's ident is the alias half or the
    // name half by looking left / right for a `.`.
    let has_dot_after = bytes.get(end).copied() == Some(b'.');
    let has_dot_before = start > 0 && bytes[start - 1] == b'.';
    if has_dot_after {
        // Cursor is on the alias.
        let name_start = end + 1;
        let mut name_end = name_start;
        while name_end < bytes.len() && is_ident_continuation(bytes[name_end]) {
            name_end += 1;
        }
        let name = std::str::from_utf8(&bytes[name_start..name_end]).ok()?;
        if name.is_empty() || FACET_NAMES.contains(&ident) {
            return None;
        }
        return Some((ident.to_string(), name.to_string()));
    }
    if has_dot_before {
        // Cursor is on the name half; walk left to find the alias.
        let alias_end = start - 1;
        let mut alias_start = alias_end;
        while alias_start > 0 && is_ident_continuation(bytes[alias_start - 1]) {
            alias_start -= 1;
        }
        // Skip nothing — dot subtraction was of the dot, so
        // alias_end is right ABOVE the dot.
        if alias_start == alias_end {
            return None;
        }
        let alias = std::str::from_utf8(&bytes[alias_start..alias_end]).ok()?;
        if FACET_NAMES.contains(&alias) {
            return None;
        }
        return Some((alias.to_string(), ident.to_string()));
    }
    None
}

// ---------------------------------------------------------------------
// Range + locator helpers
// ---------------------------------------------------------------------

fn single_char_range(line_1based: u32, col_1based: u32, src: &str) -> Range {
    let line = line_1based.saturating_sub(1);
    let col = col_1based.saturating_sub(1);
    // Grow the range to cover the token starting at (line, col), if
    // there's an ident-shaped run there; otherwise a single-char span.
    let line_text = nth_line(src, line as usize).unwrap_or("");
    let bytes = line_text.as_bytes();
    let start = col as usize;
    let mut end = start;
    while end < bytes.len() && is_ident_continuation(bytes[end]) {
        end += 1;
    }
    if end == start {
        end = start + 1;
    }
    Range {
        start: Position {
            line,
            character: col,
        },
        end: Position {
            line,
            character: end as u32,
        },
    }
}

fn locate_import_alias(src: &str, alias: &str) -> Option<Range> {
    // Find `as <alias>` first — the alias-clause form. Fall back to
    // just the alias token on an `import "…"` line (default alias
    // shape).
    let needle = format!("as {alias}");
    if let Some(range) = locate_needle(src, &needle) {
        // Bump the range past `as ` so it points at the alias itself.
        return Some(Range {
            start: Position {
                line: range.start.line,
                character: range.start.character + 3,
            },
            end: Position {
                line: range.end.line,
                character: range.start.character + 3 + alias.len() as u32,
            },
        });
    }
    // Fallback: locate on any `import` line.
    let mut best: Option<Range> = None;
    for (i, line) in src.split_inclusive('\n').enumerate() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("import") {
            continue;
        }
        // Aliases can be the default (trailing segment of path); prefer
        // pointing at the `import` keyword's line-start.
        let leading = line.len() - trimmed.len();
        best = Some(Range {
            start: Position {
                line: i as u32,
                character: leading as u32,
            },
            end: Position {
                line: i as u32,
                character: (leading + 6) as u32, // len("import")
            },
        });
    }
    best
}

fn locate_needle(src: &str, needle: &str) -> Option<Range> {
    let idx = src.find(needle)?;
    let (line, col) = byte_to_line_col(src, idx);
    Some(Range {
        start: Position {
            line,
            character: col,
        },
        end: Position {
            line,
            character: col + needle.len() as u32,
        },
    })
}

fn locate_rule_effect(src: &str, target_idx: usize, effect: &str) -> Option<Range> {
    let bytes = src.as_bytes();
    let word = effect.as_bytes();
    let mut i = 0usize;
    let mut in_string = false;
    let mut in_comment = false;
    let mut brace_depth = 0i32;
    let mut rule_idx = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if in_comment {
            if c == b'\n' {
                in_comment = false;
            }
            i += 1;
            continue;
        }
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
        match c {
            b'#' => {
                in_comment = true;
                i += 1;
                continue;
            }
            b'"' => {
                in_string = true;
                i += 1;
                continue;
            }
            b'{' => {
                brace_depth += 1;
                i += 1;
                continue;
            }
            b'}' => {
                brace_depth -= 1;
                i += 1;
                continue;
            }
            _ => {}
        }
        if brace_depth < 1 {
            i += 1;
            continue;
        }
        // Handle rule counting via `allow` / `deny`.
        if starts_with_word(bytes, i, b"allow") || starts_with_word(bytes, i, b"deny") {
            let is_target = starts_with_word(bytes, i, word) && rule_idx == target_idx;
            if is_target {
                let (line, col) = byte_to_line_col(src, i);
                return Some(Range {
                    start: Position {
                        line,
                        character: col,
                    },
                    end: Position {
                        line,
                        character: col + word.len() as u32,
                    },
                });
            }
            rule_idx += 1;
            i += if starts_with_word(bytes, i, b"allow") {
                5
            } else {
                4
            };
            continue;
        }
        i += 1;
    }
    None
}

fn byte_to_line_col(src: &str, byte_idx: usize) -> (u32, u32) {
    let mut line = 0u32;
    let mut col = 0u32;
    for (i, c) in src.char_indices() {
        if i >= byte_idx {
            break;
        }
        if c == '\n' {
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    (line, col)
}

fn default_range() -> Range {
    Range {
        start: Position {
            line: 0,
            character: 0,
        },
        end: Position {
            line: 0,
            character: 1,
        },
    }
}

// Public re-export so [`crate::backend`] can build resolvers around a
// map of open documents without depending on the private helpers.
pub mod resolver {
    //! [`ImportResolver`] implementations used by [`crate::backend`].
    use std::collections::HashMap;

    use tower_lsp::lsp_types::{Location, Position, Range, Url};

    use super::{locate_import_alias, ImportResolver};

    /// Resolver over an in-memory URI→source map. Used by the backend
    /// (with the [`crate::documents::Documents`] store) + tests (with a
    /// hand-populated map). Falls back to reading from disk if the
    /// resolved sibling isn't in the map.
    pub struct MapResolver<'a> {
        pub current: Url,
        pub src: &'a str,
        pub siblings: &'a HashMap<String, (Url, String)>,
    }

    impl ImportResolver for MapResolver<'_> {
        fn resolve(&self, path: &str) -> Option<Location> {
            let (uri, text) = self.siblings.get(path)?;
            // Point at the `policy "…"` header of the imported file.
            let header_line = find_policy_header_line(text).unwrap_or(0);
            Some(Location {
                uri: uri.clone(),
                range: Range {
                    start: Position {
                        line: header_line,
                        character: 0,
                    },
                    end: Position {
                        line: header_line,
                        character: 0,
                    },
                },
            })
        }

        fn self_position_of_import(&self, _path: &str, alias: &str) -> Option<Location> {
            let range = locate_import_alias(self.src, alias)?;
            Some(Location {
                uri: self.current.clone(),
                range,
            })
        }
    }

    fn find_policy_header_line(src: &str) -> Option<u32> {
        for (idx, line) in src.split_inclusive('\n').enumerate() {
            if line.trim_start().starts_with("policy") {
                return Some(idx as u32);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(line: u32, character: u32) -> Position {
        Position { line, character }
    }

    #[test]
    fn diagnostics_empty_on_well_formed_source() {
        let src = r#"policy "ok" { allow document.read(id) }"#;
        let diags = diagnostics_for(src);
        assert!(diags.is_empty(), "expected no diagnostics, got {diags:?}");
    }

    #[test]
    fn diagnostics_carry_line_and_column_for_parse_error() {
        let src = "policy \"x\" {\n  allowdocument.read(id)\n}";
        let diags = diagnostics_for(src);
        assert!(!diags.is_empty());
        let d = &diags[0];
        assert_eq!(d.severity, Some(DiagnosticSeverity::ERROR));
        assert_eq!(d.source.as_deref(), Some("wasmos-policy"));
    }

    #[test]
    fn warning_for_unused_import() {
        let src = "policy \"x\" {\n  import \"other/thing\" as thing\n  allow document.read(id)\n}";
        let diags = diagnostics_for(src);
        assert!(diags
            .iter()
            .any(|d| d.severity == Some(DiagnosticSeverity::WARNING)
                && d.message.contains("unused import")));
    }

    #[test]
    fn warning_for_orphan_deny() {
        let src = "policy \"x\" { deny document.write(id) if resource.locked == \"true\" }";
        let diags = diagnostics_for(src);
        assert!(diags
            .iter()
            .any(|d| d.severity == Some(DiagnosticSeverity::WARNING)
                && d.message.contains("orphan `deny`")));
    }

    #[test]
    fn completion_after_facet_dot_offers_fields() {
        let src = "policy \"x\" { allow document.read(id) if principal.\n}";
        // Cursor sits right after `principal.` on line 0.
        let dot_col = src.lines().next().unwrap().find("principal.").unwrap() + "principal.".len();
        let items = completions_at(src, pos(0, dot_col as u32));
        assert!(items.iter().any(|c| c.label == "id"));
        assert!(items.iter().any(|c| c.label == "role"));
    }

    #[test]
    fn completion_at_statement_position_offers_keywords() {
        let src = "policy \"x\" {\n\n}";
        let items = completions_at(src, pos(1, 0));
        assert!(items.iter().any(|c| c.label == "allow"));
        assert!(items.iter().any(|c| c.label == "deny"));
    }

    #[test]
    fn completion_after_allow_offers_snippet() {
        let src = "policy \"x\" { allow  }";
        let items = completions_at(src, pos(0, 19));
        assert!(items
            .iter()
            .any(|c| c.kind == Some(CompletionItemKind::SNIPPET)));
    }

    #[test]
    fn completion_in_expression_offers_logical_keywords_and_facets() {
        let src = "policy \"x\" { allow document.read(id) if principal.role == \"editor\" \n}";
        let items = completions_at(src, pos(0, 67));
        assert!(items.iter().any(|c| c.label == "and"));
        assert!(items.iter().any(|c| c.label == "principal"));
    }

    #[test]
    fn completion_after_alias_dot_offers_predicate_names() {
        let src = "policy \"x\" {\n  import \"std/roles\" as roles\n  allow document.read(id) if roles.\n}";
        let items = completions_at(
            src,
            pos(2, "  allow document.read(id) if roles.".len() as u32),
        );
        assert!(items.iter().any(|c| c.label == "is_editor"));
    }

    #[test]
    fn hover_over_rule_returns_authority_json() {
        let src = "policy \"h\" {\n  allow document.read(id) if principal.role == \"editor\"\n}";
        let hover = hover_for(src, pos(1, 5)).expect("hover on rule");
        if let HoverContents::Markup(MarkupContent { value, .. }) = hover.contents {
            assert!(value.contains("Compiled `Authority`"));
            assert!(value.contains("\"subject\""));
            assert!(value.contains("vela:policy-dsl"));
        } else {
            panic!("expected markup hover");
        }
    }

    #[test]
    fn hover_returns_none_outside_any_rule() {
        let src = "policy \"h\" {\n  allow document.read(id)\n}";
        assert!(hover_for(src, pos(0, 0)).is_none());
    }

    #[test]
    fn goto_definition_resolves_import_via_resolver() {
        let src = "policy \"h\" {\n  import \"peer/lib\" as lib\n  allow document.read(id) if lib.custom\n}";
        let peer_uri = Url::parse("file:///tmp/peer/lib.policy").unwrap();
        let peer_src = "policy \"lib\" { }\n".to_string();
        let mut siblings = std::collections::HashMap::new();
        siblings.insert("peer/lib".to_string(), (peer_uri.clone(), peer_src));
        let resolver = resolver::MapResolver {
            current: Url::parse("file:///tmp/x.policy").unwrap(),
            src,
            siblings: &siblings,
        };
        let loc = goto_definition(
            src,
            pos(2, "  allow document.read(id) if lib".len() as u32),
            &resolver,
        )
        .expect("goto def");
        assert_eq!(loc.uri, peer_uri);
        assert_eq!(loc.range.start.line, 0);
    }

    #[test]
    fn goto_definition_falls_back_to_import_line_when_resolver_misses() {
        let src = "policy \"h\" {\n  import \"peer/lib\" as lib\n  allow document.read(id) if lib.custom\n}";
        let resolver = SelfResolver {
            src,
            uri: Url::parse("file:///tmp/x.policy").unwrap(),
        };
        let loc = goto_definition(
            src,
            pos(2, "  allow document.read(id) if lib".len() as u32),
            &resolver,
        )
        .expect("goto def fallback");
        assert_eq!(loc.range.start.line, 1);
    }

    #[test]
    fn goto_definition_ignores_facet_reference() {
        let src = "policy \"h\" {\n  allow document.read(id) if principal.role == \"editor\"\n}";
        let resolver = SelfResolver {
            src,
            uri: Url::parse("file:///tmp/x.policy").unwrap(),
        };
        // Cursor sits on `principal` — a facet, not an alias.
        let loc = goto_definition(
            src,
            pos(1, "  allow document.read(id) if pri".len() as u32),
            &resolver,
        );
        assert!(loc.is_none());
    }

    #[test]
    fn classify_cursor_recognises_facet_dot() {
        let src = "policy \"x\" { allow document.read(id) if principal.\n}";
        let dot_col = src.lines().next().unwrap().find("principal.").unwrap() + "principal.".len();
        assert_eq!(
            classify_cursor(src, pos(0, dot_col as u32)),
            CursorContext::FacetField(Facet::Principal)
        );
    }
}
