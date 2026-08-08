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
    CodeAction, CodeActionKind, CodeActionOrCommand, CompletionItem, CompletionItemKind,
    Diagnostic, DiagnosticSeverity, Documentation, Hover, HoverContents, InsertTextFormat,
    Location, MarkupContent, MarkupKind, Position, Range, TextEdit, Url, WorkspaceEdit,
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
// Code actions (D-017 Phase-4)
// ---------------------------------------------------------------------

/// The alias → stdlib-path mapping the LSP knows about. Currently only
/// the built-in `std/roles` library is stdlib-resolvable; any additional
/// library must be author-declared. Kept in sync with
/// [`wasmos_policy::STD_ROLES_PATH`] + the runtime's
/// `stdlib_roles()` registration.
///
/// Exposed as a slice so the code-action analysis stays a pure function
/// (no `HashMap` allocation on the hot path) — the list is tiny.
pub const STDLIB_ALIAS_MAP: &[(&str, &str)] = &[("roles", "std/roles")];

/// Compute code actions for the given URI + range + diagnostics.
///
/// Phase-4 emits one class of action — `QuickFix` for a
/// `<stdlib-alias>.<name>` reference in the buffer that lacks an
/// explicit `import "<stdlib-path>" as <alias>` line. Fires in two
/// shapes:
///
/// 1. Attached to an `UnknownPredicateAlias` diagnostic (the client
///    passes it in via `CodeActionContext`) — the classic quickfix
///    surface. Only stdlib-mapped aliases produce a suggestion; a
///    user-named unknown alias is the author's decision to resolve.
/// 2. Cursor-position surfacing — even when the runtime already
///    auto-provides the alias (as it does for `std/roles`), the LSP
///    still offers to make the import explicit. Authors that prefer
///    explicit imports get a one-click way to convert; authors that
///    don't can ignore the lightbulb.
///
/// Deduplicated: at most one action per (stdlib alias) even if both
/// shapes fire, so the client doesn't render two identical quickfix
/// entries.
#[must_use]
pub fn compute_code_actions(
    src: &str,
    uri: &Url,
    diagnostics: &[Diagnostic],
) -> Vec<CodeActionOrCommand> {
    let mut out = Vec::new();
    let declared: BTreeSet<String> = declared_aliases(src);
    let mut emitted: HashSet<String> = HashSet::new();
    // Path 1 — diagnostics-driven.
    for diag in diagnostics {
        let Some((alias, _name)) = parse_unknown_alias_message(&diag.message) else {
            continue;
        };
        let Some(path) = stdlib_path_for_alias(&alias) else {
            continue;
        };
        if declared.contains(&alias) || emitted.contains(&alias) {
            continue;
        }
        let Some(edit) = insert_import_edit(src, uri, path, &alias) else {
            continue;
        };
        emitted.insert(alias.clone());
        out.push(CodeActionOrCommand::CodeAction(CodeAction {
            title: format!("Import `{path}` as `{alias}`"),
            kind: Some(CodeActionKind::QUICKFIX),
            diagnostics: Some(vec![diag.clone()]),
            edit: Some(edit),
            command: None,
            is_preferred: Some(true),
            disabled: None,
            data: None,
        }));
    }
    // Path 2 — cursor-context: for each `<alias>.<name>` where `alias`
    // is a stdlib alias not yet declared, offer the same import action.
    if let Ok(policy) = wasmos_policy::parse(src) {
        let mut used_stdlib_aliases: BTreeSet<String> = BTreeSet::new();
        for rule in &policy.rules {
            if let Some(cond) = &rule.condition {
                collect_stdlib_alias_uses(cond, &mut used_stdlib_aliases);
            }
            if let Some(cond) = &rule.while_condition {
                collect_stdlib_alias_uses(cond, &mut used_stdlib_aliases);
            }
        }
        for alias in used_stdlib_aliases {
            if declared.contains(&alias) || emitted.contains(&alias) {
                continue;
            }
            let Some(path) = stdlib_path_for_alias(&alias) else {
                continue;
            };
            let Some(edit) = insert_import_edit(src, uri, path, &alias) else {
                continue;
            };
            emitted.insert(alias.clone());
            out.push(CodeActionOrCommand::CodeAction(CodeAction {
                title: format!("Import `{path}` as `{alias}`"),
                kind: Some(CodeActionKind::QUICKFIX),
                diagnostics: None,
                edit: Some(edit),
                command: None,
                is_preferred: Some(false),
                disabled: None,
                data: None,
            }));
        }
    }
    out
}

/// Collect the set of stdlib-mapped aliases that appear in `expr`.
fn collect_stdlib_alias_uses(expr: &Expr, out: &mut BTreeSet<String>) {
    match expr {
        Expr::Predicate { alias, args, .. } => {
            if stdlib_path_for_alias(alias).is_some() {
                out.insert(alias.as_ref().to_string());
            }
            for a in args {
                collect_stdlib_alias_uses(a, out);
            }
        }
        Expr::Logical { lhs, rhs, .. } | Expr::Compare { lhs, rhs, .. } => {
            collect_stdlib_alias_uses(lhs, out);
            collect_stdlib_alias_uses(rhs, out);
        }
        Expr::Not { inner } => collect_stdlib_alias_uses(inner, out),
        Expr::Var { .. } | Expr::Literal(_) | Expr::Index { .. } => {}
    }
}

/// Lookup helper for [`STDLIB_ALIAS_MAP`]. Returns the library path
/// bound to `alias`, or `None` if the alias isn't a stdlib one.
#[must_use]
pub fn stdlib_path_for_alias(alias: &str) -> Option<&'static str> {
    STDLIB_ALIAS_MAP
        .iter()
        .find(|(a, _)| *a == alias)
        .map(|(_, p)| *p)
}

/// Extract `(alias, name)` from an `UnknownPredicateAlias`
/// diagnostic message. The format is fixed by
/// [`wasmos_policy::CompileError::UnknownPredicateAlias`]'s `Display`
/// impl — the LSP diagnostic reuses the same text. We match on a
/// backtick-quoted `<alias>.<name>` substring rather than a code
/// discriminator so the LSP doesn't have to route error types through
/// the wire.
fn parse_unknown_alias_message(message: &str) -> Option<(String, String)> {
    // Match `<alias>.<name>` inside the diagnostic message, and require
    // the "unknown predicate reference" prefix (via the compiler's
    // display form) so an unrelated diagnostic that happened to mention
    // an `<alias>.<name>`-shaped token in its body isn't misinterpreted.
    if !message.contains("unknown predicate reference") {
        return None;
    }
    // Find first backtick, then walk to the next backtick; parse
    // `alias.name` from between.
    let start = message.find('`')?;
    let rest = &message[start + 1..];
    let end = rest.find('`')?;
    let inside = &rest[..end];
    let mut parts = inside.splitn(2, '.');
    let alias = parts.next()?.to_string();
    let name = parts.next()?.to_string();
    if alias.is_empty() || name.is_empty() {
        return None;
    }
    Some((alias, name))
}

/// Produce a [`WorkspaceEdit`] that inserts an `import "<path>" as
/// <alias>` line at the appropriate spot in `src`:
///
/// 1. If any `import` lines already exist, insert on the line
///    immediately after the last one, matching its indentation.
/// 2. Otherwise, insert on the line immediately after the `policy "…"
///    {` header line, matching the header line's indent + 2 spaces.
/// 3. If we can't find the `{`, return `None` (nothing safe to do).
fn insert_import_edit(src: &str, uri: &Url, path: &str, alias: &str) -> Option<WorkspaceEdit> {
    let (line, indent) = insertion_line_and_indent(src)?;
    let text = format!("{indent}import \"{path}\" as {alias}\n");
    let position = Position { line, character: 0 };
    let edit = TextEdit {
        range: Range {
            start: position,
            end: position,
        },
        new_text: text,
    };
    let mut changes = std::collections::HashMap::new();
    changes.insert(uri.clone(), vec![edit]);
    Some(WorkspaceEdit {
        changes: Some(changes),
        document_changes: None,
        change_annotations: None,
    })
}

/// Compute where to insert a new `import` line + what indent to use.
fn insertion_line_and_indent(src: &str) -> Option<(u32, String)> {
    let mut last_import_line: Option<(u32, String)> = None;
    let mut policy_body_line: Option<(u32, String)> = None;
    for (idx, line) in src.split_inclusive('\n').enumerate() {
        let trimmed = line.trim_start();
        let indent: String = line
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        if trimmed.starts_with("import ") || trimmed.starts_with("import\t") {
            last_import_line = Some((idx as u32, indent.clone()));
            continue;
        }
        if policy_body_line.is_none() && trimmed.starts_with("policy") && trimmed.contains('{') {
            // The body starts on the NEXT line — but pick an indent
            // that's the header's leading indent plus two spaces (a
            // sane default for a body statement).
            let mut body_indent = indent;
            body_indent.push_str("  ");
            policy_body_line = Some(((idx + 1) as u32, body_indent));
        }
    }
    if let Some((line, indent)) = last_import_line {
        // Insert on the line AFTER the last import.
        return Some((line + 1, indent));
    }
    policy_body_line
}

// ---------------------------------------------------------------------
// Rename (D-017 Phase-4)
// ---------------------------------------------------------------------

/// The kind of token the cursor sits on, per the rename analysis. A
/// rename is only legal on `Alias` — the other variants explain WHY the
/// rename isn't offered so `prepare_rename` can pick a specific
/// rejection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameTarget {
    /// Cursor is on an alias — either in an `import "…" as <alias>`
    /// clause or in an `<alias>.<name>` predicate reference. `range` is
    /// the token span in the current line.
    Alias { name: String, range: Range },
    /// Cursor is on a reserved facet root (`principal`/`resource`/
    /// `action`/`context`). Reject.
    FacetRoot,
    /// Cursor is on the `<name>` half of `<alias>.<name>`. Phase-4
    /// doesn't cross library boundaries — reject.
    PredicateName,
    /// Cursor isn't on a renameable token at all.
    None,
}

/// Classify the token at `position` for rename purposes.
#[must_use]
pub fn prepare_rename(src: &str, position: Position) -> RenameTarget {
    let Some(line) = nth_line(src, position.line as usize) else {
        return RenameTarget::None;
    };
    let bytes = line.as_bytes();
    let col = position.character as usize;
    let mut start = col.min(bytes.len());
    while start > 0 && is_ident_continuation(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = col.min(bytes.len());
    while end < bytes.len() && is_ident_continuation(bytes[end]) {
        end += 1;
    }
    if start == end {
        return RenameTarget::None;
    }
    let Ok(ident) = std::str::from_utf8(&bytes[start..end]) else {
        return RenameTarget::None;
    };
    if FACET_NAMES.contains(&ident) {
        return RenameTarget::FacetRoot;
    }
    // Facet-field / predicate-name distinction: if the token is
    // preceded by `<leading>.` and `<leading>` is either a facet or an
    // alias, we're on the RHS half.
    let has_dot_before = start > 0 && bytes[start - 1] == b'.';
    let has_dot_after = bytes.get(end).copied() == Some(b'.');
    if has_dot_before {
        // We're on the name half. If the leading was a facet, it's a
        // facet field (a variable-parameter equivalent) — not a rename
        // target. If leading was an alias, it's a predicate name —
        // reject per the Phase-4 scope.
        return RenameTarget::PredicateName;
    }
    // Distinguish alias occurrences from bare identifiers we don't
    // recognize. The alias set spans:
    //   - declared imports (`import "…" as <ident>`)
    //   - the auto-stdlib alias `roles` (implicit even when unimported)
    //   - the alias-half of any `<alias>.<name>` in the source
    let aliases = collect_alias_universe(src);
    if !has_dot_after && !aliases.contains(ident) {
        return RenameTarget::None;
    }
    let range = Range {
        start: Position {
            line: position.line,
            character: start as u32,
        },
        end: Position {
            line: position.line,
            character: end as u32,
        },
    };
    RenameTarget::Alias {
        name: ident.to_string(),
        range,
    }
}

/// Compute the [`WorkspaceEdit`] that renames every occurrence of the
/// alias-under-cursor to `new_name` in the current file. Returns `None`
/// if the cursor isn't on a valid rename target (see [`RenameTarget`]).
///
/// The rename touches only the current buffer — for cross-file rename
/// see [`compute_workspace_rename_edits`].
#[must_use]
pub fn compute_rename_edits(
    src: &str,
    position: Position,
    uri: &Url,
    new_name: &str,
) -> Option<WorkspaceEdit> {
    let RenameTarget::Alias { name: old, .. } = prepare_rename(src, position) else {
        return None;
    };
    if !is_valid_identifier(new_name) {
        return None;
    }
    if new_name == old {
        // No-op rename; return an empty edit rather than `None` so the
        // client doesn't spuriously report a failed rename.
        return Some(WorkspaceEdit {
            changes: Some(std::collections::HashMap::new()),
            document_changes: None,
            change_annotations: None,
        });
    }
    let edits = alias_occurrence_edits(src, &old, new_name);
    if edits.is_empty() {
        return None;
    }
    let mut changes = std::collections::HashMap::new();
    changes.insert(uri.clone(), edits);
    Some(WorkspaceEdit {
        changes: Some(changes),
        document_changes: None,
        change_annotations: None,
    })
}

/// The outcome of a workspace-file scan for the same alias.
#[derive(Debug, Clone)]
pub struct WorkspaceRenameNote {
    /// URI of the peer file the LSP considered.
    pub uri: Url,
    /// Human-readable reason the peer was NOT rewritten. `None` when
    /// the peer's edits are included in the workspace edit — a
    /// successful rewrite carries no note.
    pub reason: Option<String>,
}

/// Cross-file (workspace-wide) rename (D-017 Phase-5). Rewrites the
/// alias-under-cursor in every peer `.policy` file that binds the SAME
/// library path.
///
/// Behaviour vs. [`compute_rename_edits`]:
///
/// - The origin file (`origin_uri` / `origin_src`) is always
///   rewritten — same edits [`compute_rename_edits`] would produce.
/// - Every peer file whose parse contains an `import "<path>" as
///   <alias>` where `<path>` matches the origin's alias binding gets
///   its own edits included.
/// - Peer files that use the alias without importing it — a
///   compile-time error at the peer — are skipped and a note surfaces
///   in the returned [`WorkspaceRenameNote`] list.
/// - Peer files that don't parse are skipped and noted.
/// - Peer files that bind the alias to a DIFFERENT library path are
///   left alone (isolation) — the notes list mentions them so the LSP
///   can log why the client isn't seeing an edit there.
///
/// The alias name is NOT rewritten inside imported LIBRARY paths — the
/// `import "std/roles"` string literal stays intact; only alias
/// identifiers change.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn compute_workspace_rename_edits(
    origin_src: &str,
    origin_uri: &Url,
    position: Position,
    new_name: &str,
    peer_files: &[(Url, Arc<str>)],
) -> (Option<WorkspaceEdit>, Vec<WorkspaceRenameNote>) {
    let RenameTarget::Alias { name: old, .. } = prepare_rename(origin_src, position) else {
        return (None, Vec::new());
    };
    if !is_valid_identifier(new_name) {
        return (None, Vec::new());
    }
    if new_name == old {
        return (
            Some(WorkspaceEdit {
                changes: Some(std::collections::HashMap::new()),
                document_changes: None,
                change_annotations: None,
            }),
            Vec::new(),
        );
    }
    // Determine which library path the origin's alias binds. If the
    // origin doesn't bind the alias via `import` (e.g. the alias is
    // the auto-provided `roles` stdlib), we still rename in the origin
    // buffer but only touch peers that bind the SAME implicit alias
    // (matched by name in the peer).
    let origin_binding_path = binding_path_for_alias(origin_src, &old);
    let mut changes: std::collections::HashMap<Url, Vec<TextEdit>> =
        std::collections::HashMap::new();
    let mut notes: Vec<WorkspaceRenameNote> = Vec::new();
    // Origin edits — same shape as the single-file rename.
    let origin_edits = alias_occurrence_edits(origin_src, &old, new_name);
    if !origin_edits.is_empty() {
        changes.insert(origin_uri.clone(), origin_edits);
    }
    // Peer edits — skip the origin itself.
    for (peer_uri, peer_text) in peer_files {
        if peer_uri == origin_uri {
            continue;
        }
        let peer_src = peer_text.as_ref();
        let Ok(peer_policy) = wasmos_policy::parse(peer_src) else {
            notes.push(WorkspaceRenameNote {
                uri: peer_uri.clone(),
                reason: Some(format!(
                    "skipped {}: file does not parse",
                    peer_uri.as_str()
                )),
            });
            continue;
        };
        let peer_binding = peer_policy
            .imports
            .iter()
            .find(|imp| imp.alias.as_ref() == old)
            .map(|imp| imp.path.as_ref().to_string());
        match (origin_binding_path.as_ref(), peer_binding.as_ref()) {
            (Some(origin_path), Some(peer_path)) if origin_path == peer_path => {
                let edits = alias_occurrence_edits(peer_src, &old, new_name);
                if !edits.is_empty() {
                    changes.insert(peer_uri.clone(), edits);
                }
            }
            (Some(_), Some(_)) => {
                notes.push(WorkspaceRenameNote {
                    uri: peer_uri.clone(),
                    reason: Some(format!(
                        "skipped {}: alias `{}` binds a different library — leaving alone",
                        peer_uri.as_str(),
                        old
                    )),
                });
            }
            (None, None) => {
                // Both use the alias without an import binding (implicit
                // stdlib). Rewrite so the rename stays consistent
                // across peers.
                let edits = alias_occurrence_edits(peer_src, &old, new_name);
                if !edits.is_empty() {
                    changes.insert(peer_uri.clone(), edits);
                }
            }
            (Some(_), None) => {
                // The peer USES the alias without importing it — a
                // compile-time error at the peer. Not our job to
                // rewrite it; the peer's author needs to add the
                // import first. Skip with a note.
                let peer_uses_alias = peer_uses_alias(peer_src, &old);
                if peer_uses_alias {
                    notes.push(WorkspaceRenameNote {
                        uri: peer_uri.clone(),
                        reason: Some(format!(
                            "skipped {}: alias `{}` used without an import — compile error at peer",
                            peer_uri.as_str(),
                            old
                        )),
                    });
                }
            }
            (None, Some(_)) => {
                // Origin doesn't import (implicit stdlib); peer imports
                // a specific library under this alias. Don't rewrite
                // the peer — its binding is unrelated to the origin's
                // implicit one.
                notes.push(WorkspaceRenameNote {
                    uri: peer_uri.clone(),
                    reason: Some(format!(
                        "skipped {}: alias `{}` bound to an explicit import — leaving alone",
                        peer_uri.as_str(),
                        old
                    )),
                });
            }
        }
    }
    if changes.is_empty() {
        return (None, notes);
    }
    (
        Some(WorkspaceEdit {
            changes: Some(changes),
            document_changes: None,
            change_annotations: None,
        }),
        notes,
    )
}

/// Look up the import path an alias binds to in `src`, if any.
fn binding_path_for_alias(src: &str, alias: &str) -> Option<String> {
    let policy = wasmos_policy::parse(src).ok()?;
    policy
        .imports
        .iter()
        .find(|imp| imp.alias.as_ref() == alias)
        .map(|imp| imp.path.as_ref().to_string())
}

fn peer_uses_alias(src: &str, alias: &str) -> bool {
    let Ok(policy) = wasmos_policy::parse(src) else {
        return false;
    };
    let mut used: HashSet<String> = HashSet::new();
    for rule in &policy.rules {
        if let Some(cond) = &rule.condition {
            collect_predicate_aliases(cond, &mut used);
        }
        if let Some(cond) = &rule.while_condition {
            collect_predicate_aliases(cond, &mut used);
        }
    }
    used.contains(alias)
}

/// Reserved words the DSL treats as keywords — including the facet
/// roots even though they don't reach the lexer's keyword table (the
/// parser recognizes them by string).
const RESERVED_KEYWORDS: &[&str] = &[
    "policy",
    "version",
    "import",
    "as",
    "allow",
    "deny",
    "if",
    "on",
    "until",
    "while",
    "and",
    "or",
    "not",
    "true",
    "false",
    "principal",
    "resource",
    "action",
    "context",
];

/// Whether `s` is a legal wasmos-policy identifier — the parser's rule:
/// leading `[A-Za-z_]`, tail `[A-Za-z0-9_]`, and not a reserved
/// keyword. Kept in sync with the lexer.
fn is_valid_identifier(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let bytes = s.as_bytes();
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return false;
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        return false;
    }
    !RESERVED_KEYWORDS.contains(&s)
}

/// Collect every `TextEdit` that renames the alias `old` → `new` in
/// `src`. Rewrites the `import "…" as <old>` binding AND every
/// `<old>.<name>` occurrence in a rule expression. Skips comments and
/// string literals to avoid false positives.
fn alias_occurrence_edits(src: &str, old: &str, new: &str) -> Vec<TextEdit> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let old_bytes = old.as_bytes();
    let mut i = 0usize;
    let mut in_string = false;
    let mut in_comment = false;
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
        if c == b'#' {
            in_comment = true;
            i += 1;
            continue;
        }
        if c == b'"' {
            in_string = true;
            i += 1;
            continue;
        }
        // Word-boundary match on `old`.
        if i + old_bytes.len() <= bytes.len() && &bytes[i..i + old_bytes.len()] == old_bytes {
            let prev = if i == 0 { b' ' } else { bytes[i - 1] };
            let after = bytes.get(i + old_bytes.len()).copied().unwrap_or(b' ');
            if !is_ident_continuation(prev) && !is_ident_continuation(after) {
                // Emit an edit for this occurrence.
                let (line, col) = byte_to_line_col(src, i);
                let range = Range {
                    start: Position {
                        line,
                        character: col,
                    },
                    end: Position {
                        line,
                        character: col + old_bytes.len() as u32,
                    },
                };
                out.push(TextEdit {
                    range,
                    new_text: new.to_string(),
                });
                i += old_bytes.len();
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Universe of alias names the LSP considers renameable. Includes
/// declared imports, `<alias>.<name>` references, and the implicit
/// `roles` stdlib alias.
fn collect_alias_universe(src: &str) -> HashSet<String> {
    let mut out: HashSet<String> = HashSet::new();
    out.insert("roles".to_string());
    if let Ok(policy) = wasmos_policy::parse(src) {
        for imp in &policy.imports {
            out.insert(imp.alias.as_ref().to_string());
        }
        for rule in &policy.rules {
            if let Some(cond) = &rule.condition {
                collect_predicate_aliases(cond, &mut out);
            }
            if let Some(cond) = &rule.while_condition {
                collect_predicate_aliases(cond, &mut out);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------
// Semantic tokens (D-017 Phase-4)
// ---------------------------------------------------------------------

use tower_lsp::lsp_types::{SemanticToken, SemanticTokenType, SemanticTokens};

/// The semantic-token type legend the server registers. The LSP wire
/// carries token types as u32 indexes into this list; the client uses
/// its theme's mapping from type name → color.
pub const SEMANTIC_TOKEN_TYPES: &[SemanticTokenType] = &[
    SemanticTokenType::KEYWORD,     // 0 - policy/import/etc.
    SemanticTokenType::NAMESPACE,   // 1 - facet root, alias name
    SemanticTokenType::FUNCTION,    // 2 - predicate name, action operation
    SemanticTokenType::VARIABLE,    // 3 - action namespace
    SemanticTokenType::PARAMETER,   // 4 - resource variable
    SemanticTokenType::TYPE,        // 5 - reserved
    SemanticTokenType::STRING,      // 6 - string literals
    SemanticTokenType::NUMBER,      // 7 - numeric literals (inc. duration)
    SemanticTokenType::COMMENT,     // 8 - # comments
    SemanticTokenType::OPERATOR,    // 9 - ==, !=, *
    SemanticTokenType::ENUM_MEMBER, // 10 - facet field
];

// Index constants — keep in sync with the array above so the compiler
// catches any off-by-one when we add token types.
const T_KEYWORD: u32 = 0;
const T_NAMESPACE: u32 = 1;
const T_FUNCTION: u32 = 2;
const T_VARIABLE: u32 = 3;
const T_PARAMETER: u32 = 4;
#[allow(dead_code)]
const T_TYPE: u32 = 5;
const T_STRING: u32 = 6;
const T_NUMBER: u32 = 7;
const T_COMMENT: u32 = 8;
const T_OPERATOR: u32 = 9;
const T_ENUM_MEMBER: u32 = 10;

/// One token before delta encoding — absolute line + start column so
/// the walker can sort them, then a second pass delta-encodes into
/// [`SemanticToken`] payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RawToken {
    line: u32,
    start: u32,
    length: u32,
    token_type: u32,
    modifiers: u32,
}

/// Compute the semantic-tokens payload for the buffer.
///
/// The LSP wire encoding requires tokens sorted by (line, column) and
/// then delta-encoded (line offset from previous token, column offset
/// from previous token when on the same line). We compute absolute
/// tokens first, sort + dedupe, then run the delta pass.
///
/// A parse failure produces an empty payload — the diagnostics channel
/// already surfaces the error; better to have no coloring than
/// misleading coloring.
#[must_use]
pub fn compute_semantic_tokens(src: &str) -> SemanticTokens {
    let mut raw = walk_semantic_tokens(src);
    raw.sort_by_key(|t| (t.line, t.start));
    raw.dedup_by_key(|t| (t.line, t.start, t.length));

    let mut data: Vec<SemanticToken> = Vec::with_capacity(raw.len());
    let mut prev_line = 0u32;
    let mut prev_start = 0u32;
    for tok in raw {
        let delta_line = tok.line - prev_line;
        let delta_start = if delta_line == 0 {
            tok.start - prev_start
        } else {
            tok.start
        };
        data.push(SemanticToken {
            delta_line,
            delta_start,
            length: tok.length,
            token_type: tok.token_type,
            token_modifiers_bitset: tok.modifiers,
        });
        prev_line = tok.line;
        prev_start = tok.start;
    }
    SemanticTokens {
        result_id: None,
        data,
    }
}

/// Walk the raw source producing per-token semantic assignments. This
/// is deliberately lexical — we don't need the parser to produce the
/// token stream because the DSL is so small, and this way parse errors
/// still get partial coloring.
#[allow(clippy::too_many_lines)]
fn walk_semantic_tokens(src: &str) -> Vec<RawToken> {
    let mut out: Vec<RawToken> = Vec::new();
    let bytes = src.as_bytes();
    let mut line = 0u32;
    let mut col = 0u32;
    let mut i = 0usize;
    // Track the previous NON-whitespace, NON-comment token so we can
    // classify contextual tokens like the field after a facet-dot.
    let mut prev_word: Option<String> = None;
    let mut prev_symbol: Option<u8> = None;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'\n' {
            i += 1;
            line += 1;
            col = 0;
            continue;
        }
        if c == b' ' || c == b'\t' || c == b'\r' {
            i += 1;
            col += 1;
            continue;
        }
        // Comment — colorize whole run.
        if c == b'#' {
            let start_col = col;
            let start = i;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
                col += 1;
            }
            out.push(RawToken {
                line,
                start: start_col,
                length: (i - start) as u32,
                token_type: T_COMMENT,
                modifiers: 0,
            });
            prev_word = None;
            prev_symbol = None;
            continue;
        }
        // String literal — colorize whole span (including quotes).
        if c == b'"' {
            let start_col = col;
            let start_line = line;
            let start = i;
            i += 1;
            col += 1;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    col += 2;
                    continue;
                }
                if bytes[i] == b'\n' {
                    line += 1;
                    col = 0;
                } else {
                    col += 1;
                }
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
                col += 1;
            }
            // Only emit the token if the string sits on one line — the
            // LSP delta encoding doesn't naturally express multiline
            // tokens without pre-splitting; the parser rejects newlines
            // in strings anyway, so this is a defensive branch.
            if line == start_line {
                out.push(RawToken {
                    line: start_line,
                    start: start_col,
                    length: (i - start) as u32,
                    token_type: T_STRING,
                    modifiers: 0,
                });
            }
            prev_word = None;
            prev_symbol = None;
            continue;
        }
        // Numeric literal (integer / decimal / duration).
        if c.is_ascii_digit() {
            let start_col = col;
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
                col += 1;
            }
            if i < bytes.len()
                && bytes[i] == b'.'
                && i + 1 < bytes.len()
                && bytes[i + 1].is_ascii_digit()
            {
                i += 1;
                col += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                    col += 1;
                }
            }
            // Duration suffix.
            if i < bytes.len()
                && matches!(bytes[i], b's' | b'm' | b'h' | b'd' | b'w')
                && (i + 1 >= bytes.len()
                    || !(bytes[i + 1].is_ascii_alphanumeric() || bytes[i + 1] == b'_'))
            {
                i += 1;
                col += 1;
            }
            out.push(RawToken {
                line,
                start: start_col,
                length: (i - start) as u32,
                token_type: T_NUMBER,
                modifiers: 0,
            });
            prev_word = None;
            prev_symbol = None;
            continue;
        }
        // Identifier or keyword.
        if c.is_ascii_alphabetic() || c == b'_' {
            let start_col = col;
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
                col += 1;
            }
            let word = std::str::from_utf8(&bytes[start..i]).unwrap_or("");
            let length = (i - start) as u32;
            let token_type = classify_identifier(word, prev_word.as_deref(), prev_symbol, bytes, i);
            out.push(RawToken {
                line,
                start: start_col,
                length,
                token_type,
                modifiers: 0,
            });
            prev_word = Some(word.to_string());
            prev_symbol = None;
            continue;
        }
        // Operators + punctuation.
        let two = if i + 1 < bytes.len() {
            &bytes[i..=i + 1]
        } else {
            &bytes[i..=i]
        };
        if two == b"==" || two == b"!=" {
            out.push(RawToken {
                line,
                start: col,
                length: 2,
                token_type: T_OPERATOR,
                modifiers: 0,
            });
            i += 2;
            col += 2;
            prev_word = None;
            prev_symbol = None;
            continue;
        }
        if c == b'*' {
            out.push(RawToken {
                line,
                start: col,
                length: 1,
                token_type: T_OPERATOR,
                modifiers: 0,
            });
            i += 1;
            col += 1;
            prev_word = None;
            prev_symbol = None;
            continue;
        }
        // Bare punctuation (dot, comma, braces, brackets, parens) —
        // don't emit a semantic token; the tree-sitter grammar already
        // colors them and there's no themable "punctuation" scope in
        // the LSP standard token type list. Track it for context.
        //
        // Special case: preserve `prev_word` across a single `.` so a
        // subsequent identifier sees the LHS of `<x>.<y>` for
        // classification. Any other punctuation resets `prev_word`.
        prev_symbol = Some(c);
        if c != b'.' {
            prev_word = None;
        }
        i += 1;
        col += 1;
    }
    out
}

fn classify_identifier(
    word: &str,
    prev_word: Option<&str>,
    prev_symbol: Option<u8>,
    bytes: &[u8],
    end: usize,
) -> u32 {
    // Reserved keywords — always colored as keywords regardless of
    // context.
    const KEYWORDS: &[&str] = &[
        "policy", "version", "import", "as", "allow", "deny", "if", "on", "until", "while", "and",
        "or", "not", "true", "false",
    ];
    if KEYWORDS.contains(&word) {
        return T_KEYWORD;
    }
    // Facet roots — reserved by the language, colored as namespaces.
    if FACET_NAMES.contains(&word) {
        return T_NAMESPACE;
    }
    let after_dot = prev_symbol == Some(b'.');
    // After a facet-root dot → facet field (`enum_member`).
    // After an alias-dot → predicate name (`function`).
    if after_dot {
        if let Some(prev) = prev_word {
            if FACET_NAMES.contains(&prev) {
                return T_ENUM_MEMBER;
            }
            // Not a facet — treat as predicate call.
            return T_FUNCTION;
        }
    }
    // After `import "<path>" as` → alias name.
    if prev_word == Some("as") {
        return T_NAMESPACE;
    }
    // After `allow` / `deny` → action namespace.
    if matches!(prev_word, Some("allow" | "deny")) {
        return T_VARIABLE;
    }
    // Inside action-spec parens — the resource variable.
    if prev_symbol == Some(b'(') {
        return T_PARAMETER;
    }
    // Followed by a `.` — likely an alias.
    let next_is_dot = bytes.get(end).copied() == Some(b'.');
    if next_is_dot {
        return T_NAMESPACE;
    }
    // Followed by a `(` — likely an action-operation call in `ns.op(v)`
    // or a predicate call.
    let next_is_paren = bytes.get(end).copied() == Some(b'(');
    if next_is_paren {
        return T_FUNCTION;
    }
    // Fallback: variable.
    T_VARIABLE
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

    // -----------------------------------------------------------------
    // Phase-4 unit tests (code actions / rename / semantic tokens)
    // -----------------------------------------------------------------

    #[test]
    fn code_action_emits_quickfix_for_stdlib_alias() {
        // `roles.is_editor` without an explicit import — even though
        // the runtime auto-provides it, the LSP still offers to make
        // the import explicit.
        let src = "policy \"x\" {\n  allow document.read(id) if roles.is_editor\n}";
        let uri = Url::parse("file:///tmp/q.policy").unwrap();
        let diags = diagnostics_for(src);
        let actions = compute_code_actions(src, &uri, &diags);
        assert_eq!(
            actions.len(),
            1,
            "expected one quickfix action, got {actions:?}"
        );
        if let CodeActionOrCommand::CodeAction(action) = &actions[0] {
            assert_eq!(action.kind, Some(CodeActionKind::QUICKFIX));
            assert!(action.title.contains("std/roles"));
            let edit = action.edit.as_ref().expect("edit present");
            let changes = edit.changes.as_ref().expect("changes present");
            let list = changes.get(&uri).expect("edit for uri");
            assert_eq!(list.len(), 1);
            assert!(list[0].new_text.contains("import \"std/roles\" as roles"));
        } else {
            panic!("expected CodeAction variant");
        }
    }

    #[test]
    fn code_action_skipped_when_alias_already_declared() {
        // If the author already imported `as roles` (even against a
        // non-stdlib path), don't offer the auto-import.
        let src = "policy \"x\" {\n  import \"other/thing\" as roles\n  allow document.read(id) if roles.is_editor\n}";
        let uri = Url::parse("file:///tmp/s.policy").unwrap();
        let diags = diagnostics_for(src);
        let actions = compute_code_actions(src, &uri, &diags);
        assert!(
            actions.is_empty(),
            "declared alias should not offer auto-import"
        );
    }

    #[test]
    fn code_action_ignores_non_stdlib_alias() {
        let src = "policy \"x\" {\n  allow document.read(id) if custom.pred\n}";
        let uri = Url::parse("file:///tmp/u.policy").unwrap();
        let diags = diagnostics_for(src);
        let actions = compute_code_actions(src, &uri, &diags);
        assert!(
            actions.is_empty(),
            "non-stdlib alias should not offer auto-import"
        );
    }

    #[test]
    fn parse_unknown_alias_message_extracts_pair() {
        let msg = "unknown predicate reference `roles.is_editor` in policy `x` — did you forget an `import \"...\" as roles` line?";
        let (alias, name) = parse_unknown_alias_message(msg).expect("parsed");
        assert_eq!(alias, "roles");
        assert_eq!(name, "is_editor");
    }

    #[test]
    fn prepare_rename_on_facet_root_is_rejected() {
        let src = "policy \"x\" { allow document.read(id) if principal.role == \"editor\" }";
        // Cursor on `principal`.
        let target = prepare_rename(src, pos(0, src.find("principal").unwrap() as u32 + 2));
        assert!(matches!(target, RenameTarget::FacetRoot));
    }

    #[test]
    fn prepare_rename_on_predicate_name_is_rejected() {
        let src = "policy \"x\" {\n  import \"std/roles\" as roles\n  allow document.read(id) if roles.is_editor\n}";
        // Cursor on `is_editor`.
        let line2 = src.lines().nth(2).unwrap();
        let col = line2.find("is_editor").unwrap() + 2; // +2 for middle of word
        let target = prepare_rename(src, pos(2, col as u32));
        assert!(
            matches!(target, RenameTarget::PredicateName),
            "got {target:?}"
        );
    }

    #[test]
    fn prepare_rename_on_alias_returns_range() {
        let src = "policy \"x\" {\n  import \"std/roles\" as roles\n  allow document.read(id) if roles.is_editor\n}";
        // Cursor on the alias half of `roles.is_editor` on line 2.
        let line2 = src.lines().nth(2).unwrap();
        let col = line2.find("roles.is_editor").unwrap() + 2;
        let target = prepare_rename(src, pos(2, col as u32));
        match target {
            RenameTarget::Alias { name, range } => {
                assert_eq!(name, "roles");
                assert_eq!(range.start.line, 2);
                assert_eq!(range.end.line, 2);
                assert!(range.end.character > range.start.character);
            }
            other => panic!("expected Alias, got {other:?}"),
        }
    }

    #[test]
    fn rename_edits_touch_both_definition_and_use() {
        let src = "policy \"x\" {\n  import \"std/roles\" as roles\n  allow document.read(id) if roles.is_editor\n  allow document.write(id) if roles.is_admin\n}";
        let uri = Url::parse("file:///tmp/r.policy").unwrap();
        let col = src.lines().nth(2).unwrap().find("roles.is_editor").unwrap() + 2;
        let edits = compute_rename_edits(src, pos(2, col as u32), &uri, "authz").unwrap();
        let per_uri = edits.changes.unwrap();
        let list = per_uri.get(&uri).unwrap();
        // One `import "..." as roles` + two uses.
        assert_eq!(list.len(), 3, "unexpected edit count: {list:?}");
        for e in list {
            assert_eq!(e.new_text, "authz");
        }
    }

    #[test]
    fn rename_rejects_invalid_new_name() {
        let src = "policy \"x\" {\n  import \"std/roles\" as roles\n  allow document.read(id) if roles.is_editor\n}";
        let uri = Url::parse("file:///tmp/r.policy").unwrap();
        let col = src.lines().nth(2).unwrap().find("roles.is_editor").unwrap() + 2;
        // Reserved keyword — reject.
        assert!(compute_rename_edits(src, pos(2, col as u32), &uri, "if").is_none());
        // Invalid identifier — reject.
        assert!(compute_rename_edits(src, pos(2, col as u32), &uri, "0bad").is_none());
    }

    #[test]
    fn semantic_tokens_produce_delta_encoded_stream() {
        let src = "policy \"x\" {\n  allow document.read(id)\n}";
        let tokens = compute_semantic_tokens(src);
        // At minimum: `policy`, `"x"`, `{`, `allow`, `document`, `.`,
        // `read`, `(`, `id`, `)`, `}`. Punctuation isn't emitted, so
        // we expect at least the six word tokens + the string.
        assert!(
            tokens.data.len() >= 6,
            "got {}: {:?}",
            tokens.data.len(),
            tokens.data
        );
        // Decode delta positions and check `policy` is the first
        // token, at (0, 0) after decoding.
        let mut cur_line = 0u32;
        let mut cur_char = 0u32;
        let first = tokens.data[0];
        cur_line += first.delta_line;
        cur_char = if first.delta_line == 0 {
            cur_char + first.delta_start
        } else {
            first.delta_start
        };
        assert_eq!(cur_line, 0);
        assert_eq!(cur_char, 0);
        assert_eq!(first.length, 6); // len("policy")
        assert_eq!(first.token_type, 0); // T_KEYWORD
    }

    #[test]
    fn semantic_tokens_delta_encoding_roundtrips_absolute_positions() {
        let src = "policy \"x\" {\n  allow document.read(id)\n}";
        let tokens = compute_semantic_tokens(src);
        // Decode to absolute positions and check a known token appears
        // at the expected column.
        let mut cur_line = 0u32;
        let mut cur_char = 0u32;
        let mut resolved: Vec<(u32, u32, u32, u32)> = Vec::new(); // line, char, length, type
        for tok in &tokens.data {
            cur_line += tok.delta_line;
            cur_char = if tok.delta_line == 0 {
                cur_char + tok.delta_start
            } else {
                tok.delta_start
            };
            resolved.push((cur_line, cur_char, tok.length, tok.token_type));
        }
        // `allow` should appear on line 1 at column 2 (after "  ").
        assert!(
            resolved
                .iter()
                .any(|(l, c, len, ty)| *l == 1 && *c == 2 && *len == 5 && *ty == 0),
            "no `allow` keyword at line 1 col 2: {resolved:?}"
        );
        // `document` should appear on line 1 at column 8 as a
        // variable (T_VARIABLE = 3).
        assert!(
            resolved
                .iter()
                .any(|(l, c, len, ty)| *l == 1 && *c == 8 && *len == 8 && *ty == 3),
            "no `document` variable at line 1 col 8: {resolved:?}"
        );
    }

    #[test]
    fn semantic_tokens_color_facet_field_distinct_from_predicate_name() {
        let src = "policy \"x\" {\n  import \"std/roles\" as roles\n  allow document.read(id) if principal.role == \"e\" and roles.is_editor\n}";
        let tokens = compute_semantic_tokens(src);
        // Decode to absolute positions.
        let mut cur_line = 0u32;
        let mut cur_char = 0u32;
        let mut resolved: Vec<(u32, u32, u32, u32)> = Vec::new();
        for tok in &tokens.data {
            cur_line += tok.delta_line;
            cur_char = if tok.delta_line == 0 {
                cur_char + tok.delta_start
            } else {
                tok.delta_start
            };
            resolved.push((cur_line, cur_char, tok.length, tok.token_type));
        }
        // Facet field `role` is T_ENUM_MEMBER (10).
        let line_txt = src.lines().nth(2).unwrap();
        let role_col = line_txt.find("principal.role").unwrap() + "principal.".len();
        assert!(
            resolved
                .iter()
                .any(|(l, c, len, ty)| *l == 2 && *c == role_col as u32 && *len == 4 && *ty == 10),
            "no `role` field at line 2: {resolved:?}"
        );
        // Predicate name `is_editor` is T_FUNCTION (2).
        let is_editor_col = line_txt.find("roles.is_editor").unwrap() + "roles.".len();
        assert!(
            resolved.iter().any(|(l, c, len, ty)| *l == 2
                && *c == is_editor_col as u32
                && *len == 9
                && *ty == 2),
            "no `is_editor` predicate name at line 2: {resolved:?}"
        );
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
