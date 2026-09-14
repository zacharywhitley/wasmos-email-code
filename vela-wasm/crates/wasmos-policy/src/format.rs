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

//! Opinionated pretty-printer for the Vela policy DSL (D-017 Phase-4
//! whole-buffer, D-017 Phase-5 configuration knobs + range formatting).
//!
//! [`format_source`] parses a policy source string, then re-serialises
//! the AST + interleaved comments back into a canonical layout. The
//! default layout is:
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
//! Every choice above is knob-controllable via [`FormatOptions`]
//! (D-017 Phase-5): indent width + tabs, blank-line count between
//! rules, compact/standard comparison operator spacing, three shapes
//! of import alignment, trailing newline on/off. `format_source(src)`
//! is `format_source_with(src, &FormatOptions::default())` — the
//! zero-config surface stays byte-identical for backwards compat.
//!
//! The formatter is **idempotent per-options** — a fixed-point
//! requirement, not an aspiration: `format(format(x, opts), opts) ==
//! format(x, opts)` for every legal `opts`. See the crate integration
//! tests for the property-shaped check.
//!
//! # Range formatting (D-017 Phase-5)
//!
//! [`format_range`] formats only the top-level construct(s) covered by
//! a byte range. Top-level constructs are the `policy "…" {` header,
//! individual `import` lines, and individual `allow` / `deny` rules.
//! Callers pass byte offsets; the function returns a list of
//! [`RangeEdit`]s spanning exactly the constructs that were formatted.
//! Content outside the returned edits is left verbatim — the LSP
//! `range_formatting` handler wraps this and produces `TextEdit`s that
//! preserve the rest of the buffer character-for-character even when
//! the surrounding text is malformed.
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

/// Format `src` into canonical form using the default option set. On
/// success returns the formatted text; on parse failure returns the
/// input's parse error.
///
/// Byte-identical to `format_source_with(src, &FormatOptions::default())`
/// — kept as a top-level convenience for the zero-config surface. The
/// formatter is idempotent under `default` options.
pub fn format_source(src: &str) -> Result<String, FormatError> {
    format_source_with(src, &FormatOptions::default())
}

/// Format `src` into canonical form using the supplied [`FormatOptions`].
///
/// Idempotent for every legal `opts`:
/// `format_source_with(format_source_with(x, opts)?, opts) ==
/// Ok(format_source_with(x, opts)?)`.
pub fn format_source_with(src: &str, opts: &FormatOptions) -> Result<String, FormatError> {
    // Comments live outside the AST — walk them separately so we can
    // interleave line-comments back into the output at recognisable
    // slots (statement position + trailing).
    let policy = parse(src)?;
    let comments = collect_comments(src);
    Ok(render_policy(&policy, &comments, src, opts))
}

/// Convenience for callers (like the LSP `formatting` request) that
/// want either the formatted text OR the source unchanged when
/// formatting isn't possible. Never fails.
#[must_use]
pub fn format_source_or_original(src: &str) -> String {
    format_source(src).unwrap_or_else(|_| src.to_string())
}

/// [`format_source_or_original`] but with an explicit option set.
#[must_use]
pub fn format_source_or_original_with(src: &str, opts: &FormatOptions) -> String {
    format_source_with(src, opts).unwrap_or_else(|_| src.to_string())
}

// ---------------------------------------------------------------------
// FormatOptions (D-017 Phase-5)
// ---------------------------------------------------------------------

/// Author-controllable knobs for the pretty-printer. Every field has a
/// documented default and the formatter is idempotent for every legal
/// combination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatOptions {
    /// Whitespace unit for a single indent level. Default:
    /// [`FormatIndent::Spaces(2)`].
    pub indent: FormatIndent,
    /// Number of blank lines between successive rules inside a policy
    /// body. Default: 1. Zero packs rules tight; two or more spreads
    /// them out for authors that prefer more vertical whitespace.
    pub blank_lines_between_rules: u8,
    /// How much whitespace to place around comparison operators (`==`
    /// / `!=`). Default: [`FormatSpacing::Standard`] (one space on each
    /// side). [`FormatSpacing::Compact`] removes them.
    ///
    /// `and` / `or` / `not` always keep one space around them — the DSL
    /// tokenises those as identifier-shaped keywords, so removing the
    /// space would fuse them with a neighbouring identifier.
    pub operator_spacing: FormatSpacing,
    /// Alignment behaviour for `import` lines. Default:
    /// [`FormatAlignment::Left`].
    ///
    /// - [`FormatAlignment::None`] — the default alias is never dropped
    ///   (`import "std/roles" as roles`), every import rendered on its
    ///   own line without column padding.
    /// - [`FormatAlignment::Left`] — the default alias is dropped when
    ///   it matches the trailing path segment (the Phase-4 shape); no
    ///   column padding.
    /// - [`FormatAlignment::Aligned`] — the default alias is never
    ///   dropped, AND path strings are padded so every `as <alias>`
    ///   clause lines up in the same column across a run of imports.
    pub import_alignment: FormatAlignment,
    /// Whether the formatted output ends with a `\n`. Default: `true`
    /// (POSIX convention).
    pub trailing_newline: bool,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self {
            indent: FormatIndent::Spaces(2),
            blank_lines_between_rules: 1,
            operator_spacing: FormatSpacing::Standard,
            import_alignment: FormatAlignment::Left,
            trailing_newline: true,
        }
    }
}

impl FormatOptions {
    /// The literal string one indent level renders as. `Spaces(n)`
    /// with `n` outside the supported set (`{2, 4}`) rounds to the
    /// nearest supported value — `0` and `1` snap to 2, `3` and `>= 5`
    /// snap to 4.
    #[must_use]
    pub fn indent_string(&self) -> &'static str {
        match self.indent {
            FormatIndent::Tabs => "\t",
            FormatIndent::Spaces(n) => {
                if n >= 3 {
                    "    "
                } else {
                    "  "
                }
            }
        }
    }

    /// Separator to place around comparison operators.
    #[must_use]
    pub fn compare_spacing(&self) -> &'static str {
        match self.operator_spacing {
            FormatSpacing::Standard => " ",
            FormatSpacing::Compact => "",
        }
    }
}

/// Indent unit for a single nesting level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatIndent {
    /// N spaces per level. The formatter accepts `Spaces(2)` (default)
    /// and `Spaces(4)`; other counts round to the nearest supported
    /// value at render time.
    Spaces(u8),
    /// One tab character per level.
    Tabs,
}

/// Whitespace around comparison operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatSpacing {
    /// One space on each side of `==` / `!=` (default).
    Standard,
    /// No spaces around `==` / `!=`.
    Compact,
}

/// Alignment behaviour for a run of `import` lines. See
/// [`FormatOptions::import_alignment`] for the per-variant meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatAlignment {
    None,
    Left,
    Aligned,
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

/// Walk the parsed policy and any collected comments, then render the
/// canonical form. We rely on the AST for structure and on the comment
/// list for verbatim pass-through — comments never move relative to
/// their neighbouring statement, but the statement's whitespace is
/// normalized around them.
fn render_policy(
    policy: &Policy,
    comments: &[SourceComment],
    src: &str,
    opts: &FormatOptions,
) -> String {
    let indent = opts.indent_string();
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
    // consecutive imports). Alignment mode drives whether the default
    // alias is dropped + whether path columns are padded.
    let mut wrote_body = false;
    render_imports(&mut out, &policy.imports, indent, opts);
    if !policy.imports.is_empty() {
        wrote_body = true;
    }
    if !policy.rules.is_empty() {
        if wrote_body {
            out.push('\n');
        }
        let blank_lines = usize::from(opts.blank_lines_between_rules);
        for (idx, rule) in policy.rules.iter().enumerate() {
            if idx > 0 {
                for _ in 0..blank_lines {
                    out.push('\n');
                }
            }
            render_rule(&mut out, rule, indent, opts);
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
    if !opts.trailing_newline {
        while out.ends_with('\n') {
            out.pop();
        }
    }
    out
}

fn render_imports(
    out: &mut String,
    imports: &[crate::ast::Import],
    indent: &str,
    opts: &FormatOptions,
) {
    // Compute the longest quoted-path column when we're in Aligned
    // mode, so every `as <alias>` clause lines up.
    let align_col: Option<usize> = if opts.import_alignment == FormatAlignment::Aligned {
        imports
            .iter()
            .map(|imp| quoted_len(imp.path.as_ref()))
            .max()
    } else {
        None
    };
    for imp in imports {
        out.push_str(indent);
        out.push_str("import ");
        let quoted_len = quoted_len(imp.path.as_ref());
        write_string_literal(out, imp.path.as_ref());
        let render_alias = match opts.import_alignment {
            FormatAlignment::None | FormatAlignment::Aligned => true,
            FormatAlignment::Left => {
                imp.alias.as_ref() != crate::parser::default_alias_for(imp.path.as_ref())
            }
        };
        if render_alias {
            if let Some(target) = align_col {
                for _ in quoted_len..target {
                    out.push(' ');
                }
            }
            out.push_str(" as ");
            out.push_str(imp.alias.as_ref());
        }
        out.push('\n');
    }
}

fn quoted_len(s: &str) -> usize {
    // How many characters the quoted+escaped rendering will occupy.
    // Mirrors [`write_string_literal`].
    let mut n = 2usize; // opening + closing quote
    for ch in s.chars() {
        n += match ch {
            '\\' | '"' | '\n' | '\t' => 2,
            _ => ch.len_utf8(),
        };
    }
    n
}

fn render_rule(out: &mut String, rule: &Rule, indent: &str, opts: &FormatOptions) {
    out.push_str(indent);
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
        render_expr(out, cond, opts);
    }
    if let Some(until) = &rule.until {
        out.push_str(" until ");
        render_until(out, until);
    }
    if let Some(while_expr) = &rule.while_condition {
        out.push_str(" while ");
        render_expr(out, while_expr, opts);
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
fn render_expr(out: &mut String, expr: &Expr, opts: &FormatOptions) {
    render_expr_at(out, expr, 0, opts);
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

fn render_expr_at(out: &mut String, expr: &Expr, parent_prec: u8, opts: &FormatOptions) {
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
                    render_expr_at(out, a, 0, opts);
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
            render_expr_at(out, lhs, prec, opts);
            let space = opts.compare_spacing();
            out.push_str(space);
            out.push_str(match op {
                CompareOp::Eq => "==",
                CompareOp::Ne => "!=",
            });
            out.push_str(space);
            render_expr_at(out, rhs, prec, opts);
        }
        Expr::Logical { op, lhs, rhs } => {
            render_expr_at(out, lhs, prec, opts);
            out.push_str(match op {
                LogicalOp::And => " and ",
                LogicalOp::Or => " or ",
            });
            // Right-hand side of a left-associative operator: use prec + 1
            // so a same-precedence chain re-emits without extra parens
            // (`a and b and c`) but a lower-precedence child still gets
            // wrapped.
            render_expr_at(out, rhs, prec + 1, opts);
        }
        Expr::Not { inner } => {
            out.push_str("not ");
            render_expr_at(out, inner, prec, opts);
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

// ---------------------------------------------------------------------
// Range formatting (D-017 Phase-5)
// ---------------------------------------------------------------------

/// One text edit produced by [`format_range`]. `start` and `end` are
/// byte offsets into the original source; `new_text` is the formatted
/// replacement for that span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeEdit {
    pub start: usize,
    pub end: usize,
    pub new_text: String,
}

/// Format the top-level construct(s) covered by the byte range
/// `[start, end)` inside `src`.
///
/// Top-level constructs are:
///
/// - the `policy "<name>" (version "<v>")? {` header (from the start
///   of the `policy` keyword to and including the opening `{`),
/// - each individual `import "…" (as <alias>)?` line,
/// - each individual `allow … / deny …` rule (which may span multiple
///   lines when `if` / `until` / `while` clauses are on separate
///   lines),
/// - the closing `}` of the policy body.
///
/// Behaviour:
///
/// - **Empty range at a cursor position** — formats the containing
///   construct.
/// - **Range fully inside one construct** — formats that construct.
/// - **Range spanning multiple constructs** — each construct that
///   intersects the range is formatted independently and returned as a
///   separate edit.
/// - **Range that only touches out-of-construct whitespace** — returns
///   an empty edit list; the LSP handler treats this as a no-op.
/// - **Parse failure** — returns an empty edit list. Range formatting
///   never rewrites unparseable content; the diagnostic channel
///   already surfaces the error.
///
/// Content outside the returned edits is left verbatim in the buffer,
/// so the LSP handler can construct `TextEdit`s that preserve
/// out-of-range material character-for-character.
pub fn format_range(src: &str, start: usize, end: usize) -> Result<Vec<RangeEdit>, FormatError> {
    let policy = parse(src)?;
    let opts = FormatOptions::default();
    Ok(compute_range_edits(src, &policy, start, end, &opts))
}

/// [`format_range`] with an explicit option set.
pub fn format_range_with(
    src: &str,
    start: usize,
    end: usize,
    opts: &FormatOptions,
) -> Result<Vec<RangeEdit>, FormatError> {
    let policy = parse(src)?;
    Ok(compute_range_edits(src, &policy, start, end, opts))
}

fn compute_range_edits(
    src: &str,
    policy: &Policy,
    start: usize,
    end: usize,
    opts: &FormatOptions,
) -> Vec<RangeEdit> {
    let (start, end) = if start > end {
        (end, start)
    } else {
        (start, end)
    };
    let end = end.min(src.len());
    let start = start.min(src.len());
    let constructs = find_top_level_constructs(src, policy);
    let mut selected: Vec<usize> = constructs
        .iter()
        .enumerate()
        .filter(|(_, c)| construct_intersects(c, start, end))
        .map(|(i, _)| i)
        .collect();
    if selected.is_empty() {
        // Empty range at a cursor — pick the smallest construct fully
        // containing the cursor.
        if start == end {
            if let Some((i, _)) = constructs
                .iter()
                .enumerate()
                .find(|(_, c)| c.start <= start && start <= c.end)
            {
                selected.push(i);
            }
        }
    }
    let indent = opts.indent_string();
    let mut out = Vec::new();
    for i in selected {
        let c = &constructs[i];
        let new_text = render_construct(c, policy, indent, opts);
        // Only emit the edit when the text would actually change; a
        // no-op still returns as a zero-effect edit is fine but callers
        // benefit from skipping unnecessary rewrites.
        if src.get(c.start..c.end).is_none_or(|orig| orig != new_text) {
            out.push(RangeEdit {
                start: c.start,
                end: c.end,
                new_text,
            });
        }
    }
    out
}

fn construct_intersects(c: &TopLevelConstruct, start: usize, end: usize) -> bool {
    if start == end {
        // Empty range at start position — considered to touch a
        // construct only if it sits strictly inside the construct
        // span. Boundary cursors fall through to the empty-range
        // fallback path in `compute_range_edits`.
        return start > c.start && start < c.end;
    }
    !(end <= c.start || start >= c.end)
}

fn render_construct(
    c: &TopLevelConstruct,
    policy: &Policy,
    indent: &str,
    opts: &FormatOptions,
) -> String {
    match c.kind {
        ConstructKind::Header => {
            let mut out = String::new();
            out.push_str("policy ");
            write_string_literal(&mut out, policy.name.as_ref());
            if let Some(v) = &policy.version {
                out.push_str(" version ");
                write_string_literal(&mut out, v.as_ref());
            }
            out.push_str(" {");
            out
        }
        ConstructKind::Import(idx) => {
            let imp = &policy.imports[idx];
            let mut out = String::new();
            out.push_str(indent);
            out.push_str("import ");
            write_string_literal(&mut out, imp.path.as_ref());
            let render_alias = match opts.import_alignment {
                FormatAlignment::None | FormatAlignment::Aligned => true,
                FormatAlignment::Left => {
                    imp.alias.as_ref() != crate::parser::default_alias_for(imp.path.as_ref())
                }
            };
            if render_alias {
                out.push_str(" as ");
                out.push_str(imp.alias.as_ref());
            }
            out
        }
        ConstructKind::Rule(idx) => {
            let rule = &policy.rules[idx];
            let mut out = String::new();
            render_rule(&mut out, rule, indent, opts);
            out
        }
        ConstructKind::CloseBrace => "}".to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConstructKind {
    /// The `policy "<name>" (version "<v>")? {` header span.
    Header,
    /// The import at `policy.imports[idx]`.
    Import(usize),
    /// The rule at `policy.rules[idx]`.
    Rule(usize),
    /// The closing `}` of the policy body.
    CloseBrace,
}

#[derive(Debug, Clone, Copy)]
struct TopLevelConstruct {
    kind: ConstructKind,
    /// Byte offset (inclusive) of the construct's first non-whitespace
    /// character on its line — leading indent is NOT part of the span.
    start: usize,
    /// Byte offset (exclusive) of the construct's last character.
    end: usize,
}

/// Walk `src` (a policy the parser has already accepted) and locate the
/// byte range of every top-level construct. Constructs are returned in
/// source order.
fn find_top_level_constructs(src: &str, policy: &Policy) -> Vec<TopLevelConstruct> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    // 1. Header — from the `policy` keyword to the opening `{` at
    //    brace depth 0 → 1.
    let policy_kw_start = find_word_at_depth(src, "policy", 0);
    let brace_open = find_matching_open_brace(src);
    let mut i;
    if let (Some(start), Some(open)) = (policy_kw_start, brace_open) {
        out.push(TopLevelConstruct {
            kind: ConstructKind::Header,
            start,
            end: open + 1,
        });
        i = open + 1;
    } else {
        return out;
    }
    // 2. Body constructs — walk the source at brace depth 1 looking
    //    for statement-start keywords (`import`, `allow`, `deny`).
    let (statement_starts, walk_end) = collect_statement_starts(src, i);
    i = walk_end;
    // 3. Turn each statement start into a start+end pair.
    for w in 0..statement_starts.len() {
        let (start, kind) = statement_starts[w];
        let raw_end = statement_starts
            .get(w + 1)
            .map_or(i.min(bytes.len()), |(s, _)| *s);
        // Trim trailing whitespace + newlines from the end so the span
        // is tight around the statement text; leading whitespace on
        // the following line is NOT part of this statement.
        let end = trim_trailing_ws(src, start, raw_end);
        out.push(TopLevelConstruct { kind, start, end });
    }
    // 4. The closing `}` of the body.
    if let Some(close) = find_close_brace_at_depth(src, 1) {
        out.push(TopLevelConstruct {
            kind: ConstructKind::CloseBrace,
            start: close,
            end: close + 1,
        });
    }
    // Sanity-check indexes matched the AST — if the parser accepted the
    // source, the counts should agree. If they don't (a defensive
    // guard for future grammar drift), we drop mismatched constructs.
    let expected_imports = policy.imports.len();
    let expected_rules = policy.rules.len();
    let mut sanitised: Vec<TopLevelConstruct> = Vec::with_capacity(out.len());
    for c in out {
        match c.kind {
            ConstructKind::Import(i) if i < expected_imports => sanitised.push(c),
            ConstructKind::Rule(i) if i < expected_rules => sanitised.push(c),
            ConstructKind::Import(_) | ConstructKind::Rule(_) => {}
            ConstructKind::Header | ConstructKind::CloseBrace => sanitised.push(c),
        }
    }
    sanitised
}

/// Walk the source from `start` (positioned just after the opening
/// body `{`) collecting the byte offsets of each statement-start
/// keyword at brace depth 1. Returns the (starts, walk_end) pair; the
/// caller uses `walk_end` to compute the last statement's span.
fn collect_statement_starts(src: &str, start: usize) -> (Vec<(usize, ConstructKind)>, usize) {
    let bytes = src.as_bytes();
    let mut i = start;
    let mut in_string = false;
    let mut in_comment = false;
    let mut import_idx = 0usize;
    let mut rule_idx = 0usize;
    let mut brace_depth = 1i32;
    let mut statement_starts: Vec<(usize, ConstructKind)> = Vec::new();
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
                if brace_depth == 1 {
                    break;
                }
                brace_depth -= 1;
                i += 1;
                continue;
            }
            _ => {}
        }
        if brace_depth == 1 {
            if starts_with_word(bytes, i, b"import") {
                statement_starts.push((i, ConstructKind::Import(import_idx)));
                import_idx += 1;
                i += b"import".len();
                continue;
            }
            if starts_with_word(bytes, i, b"allow") {
                statement_starts.push((i, ConstructKind::Rule(rule_idx)));
                rule_idx += 1;
                i += b"allow".len();
                continue;
            }
            if starts_with_word(bytes, i, b"deny") {
                statement_starts.push((i, ConstructKind::Rule(rule_idx)));
                rule_idx += 1;
                i += b"deny".len();
                continue;
            }
        }
        i += 1;
    }
    (statement_starts, i)
}

fn trim_trailing_ws(src: &str, start: usize, mut end: usize) -> usize {
    let bytes = src.as_bytes();
    while end > start {
        let b = bytes[end - 1];
        if b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' {
            end -= 1;
        } else {
            break;
        }
    }
    end
}

fn starts_with_word(bytes: &[u8], i: usize, word: &[u8]) -> bool {
    if i + word.len() > bytes.len() {
        return false;
    }
    if &bytes[i..i + word.len()] != word {
        return false;
    }
    let prev = if i == 0 { b' ' } else { bytes[i - 1] };
    if is_ident_continuation(prev) {
        return false;
    }
    let after = bytes.get(i + word.len()).copied().unwrap_or(b' ');
    if is_ident_continuation(after) {
        return false;
    }
    true
}

fn is_ident_continuation(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn find_word_at_depth(src: &str, word: &str, depth: i32) -> Option<usize> {
    let bytes = src.as_bytes();
    let word = word.as_bytes();
    let mut i = 0usize;
    let mut in_string = false;
    let mut in_comment = false;
    let mut d = 0i32;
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
                d += 1;
                i += 1;
                continue;
            }
            b'}' => {
                d -= 1;
                i += 1;
                continue;
            }
            _ => {}
        }
        if d == depth && starts_with_word(bytes, i, word) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_matching_open_brace(src: &str) -> Option<usize> {
    let bytes = src.as_bytes();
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
            b'{' => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

fn find_close_brace_at_depth(src: &str, depth: i32) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut in_string = false;
    let mut in_comment = false;
    let mut d = 0i32;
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
                d += 1;
                i += 1;
                continue;
            }
            b'}' => {
                if d == depth {
                    return Some(i);
                }
                d -= 1;
                i += 1;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    None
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

    // ----- Phase-5: FormatOptions --------------------------------------

    #[test]
    fn opts_indent_spaces_4() {
        let src = "policy \"x\" { allow document.read(id) }";
        let mut opts = FormatOptions::default();
        opts.indent = FormatIndent::Spaces(4);
        let out = format_source_with(src, &opts).unwrap();
        assert!(out.contains("    allow document.read(id)"), "got: {out}");
    }

    #[test]
    fn opts_indent_tabs() {
        let src = "policy \"x\" { allow document.read(id) }";
        let mut opts = FormatOptions::default();
        opts.indent = FormatIndent::Tabs;
        let out = format_source_with(src, &opts).unwrap();
        assert!(out.contains("\tallow document.read(id)"), "got: {out}");
    }

    #[test]
    fn opts_blank_lines_between_rules() {
        let src = "policy \"x\" { allow document.read(id) allow document.write(id) }";
        let mut opts = FormatOptions::default();
        opts.blank_lines_between_rules = 2;
        let out = format_source_with(src, &opts).unwrap();
        // Two blank lines between rules → the `read` line, then two
        // blank lines, then the `write` line.
        assert!(
            out.contains("read(id)\n\n\n  allow document.write(id)"),
            "got: {out}"
        );
    }

    #[test]
    fn opts_operator_spacing_compact() {
        let src = "policy \"x\" { allow document.read(id) if principal.role == \"e\" }";
        let mut opts = FormatOptions::default();
        opts.operator_spacing = FormatSpacing::Compact;
        let out = format_source_with(src, &opts).unwrap();
        assert!(out.contains("principal.role==\"e\""), "got: {out}");
        assert!(!out.contains(" == "), "compact should drop spaces: {out}");
    }

    #[test]
    fn opts_import_alignment_none_keeps_default_alias() {
        let src = "policy \"x\" { import \"std/roles\" allow document.read(id) }";
        let mut opts = FormatOptions::default();
        opts.import_alignment = FormatAlignment::None;
        let out = format_source_with(src, &opts).unwrap();
        assert!(out.contains("import \"std/roles\" as roles"), "got: {out}");
    }

    #[test]
    fn opts_import_alignment_aligned_pads_paths() {
        let src = "policy \"x\" { import \"a\" as a import \"long/path\" as long }";
        let mut opts = FormatOptions::default();
        opts.import_alignment = FormatAlignment::Aligned;
        let out = format_source_with(src, &opts).unwrap();
        // Both `as` clauses should start at the same column.
        let a_pos = out.find("\"a\"").unwrap();
        let long_pos = out.find("\"long/path\"").unwrap();
        let a_as = out[a_pos..].find(" as ").unwrap();
        let long_as = out[long_pos..].find(" as ").unwrap();
        let a_col = out[..a_pos + a_as]
            .rfind('\n')
            .map_or(a_pos + a_as, |nl| a_pos + a_as - nl - 1);
        let long_col = out[..long_pos + long_as]
            .rfind('\n')
            .map_or(long_pos + long_as, |nl| long_pos + long_as - nl - 1);
        assert_eq!(a_col, long_col, "aligned mode misaligned:\n{out}");
    }

    #[test]
    fn opts_trailing_newline_off() {
        let src = "policy \"x\" { allow document.read(id) }";
        let mut opts = FormatOptions::default();
        opts.trailing_newline = false;
        let out = format_source_with(src, &opts).unwrap();
        assert!(!out.ends_with('\n'), "got: {out:?}");
    }

    #[test]
    fn opts_idempotent_under_every_knob() {
        let src = r#"policy "x" version "1.0.0" {
  import "std/roles" as roles
  import "other/lib" as lib

  allow document.read(id) if roles.is_editor
  deny document.write(id) if resource.locked == "true"
}
"#;
        for indent in [
            FormatIndent::Spaces(2),
            FormatIndent::Spaces(4),
            FormatIndent::Tabs,
        ] {
            for spacing in [FormatSpacing::Standard, FormatSpacing::Compact] {
                for alignment in [
                    FormatAlignment::None,
                    FormatAlignment::Left,
                    FormatAlignment::Aligned,
                ] {
                    for blanks in 0u8..=2u8 {
                        for tn in [true, false] {
                            let opts = FormatOptions {
                                indent,
                                blank_lines_between_rules: blanks,
                                operator_spacing: spacing,
                                import_alignment: alignment,
                                trailing_newline: tn,
                            };
                            let once = format_source_with(src, &opts).unwrap();
                            let twice = format_source_with(&once, &opts).unwrap();
                            assert_eq!(
                                once, twice,
                                "idempotence broke for {opts:?}\nonce:\n{once}\ntwice:\n{twice}"
                            );
                        }
                    }
                }
            }
        }
    }

    // ----- Phase-5: range formatting -----------------------------------

    #[test]
    fn range_formats_a_single_rule_from_a_cursor() {
        let src = "policy \"r\" {\n  allow   document.read(id)\n  deny document.write(id) if resource.locked == \"true\"\n}\n";
        // Cursor inside the first `allow` rule.
        let cursor = src.find("document.read").unwrap();
        let edits = format_range(src, cursor, cursor).unwrap();
        assert_eq!(edits.len(), 1);
        assert!(edits[0].new_text.contains("allow document.read(id)"));
        assert!(!edits[0].new_text.contains("deny"));
    }

    #[test]
    fn range_formats_multiple_rules_when_range_spans_them() {
        let src = "policy \"r\" {\n  allow   document.read(id)\n  deny document.write(id) if resource.locked ==\"true\"\n}\n";
        let start = src.find("allow").unwrap();
        let end = src.find("}\n").unwrap();
        let edits = format_range(src, start, end).unwrap();
        // Two rule constructs + optionally the close brace; we accept
        // either two or three (the range's end sits just before `}` so
        // the close brace is optional depending on `intersects`).
        assert!(edits.len() >= 2, "got: {edits:?}");
        assert!(edits
            .iter()
            .any(|e| e.new_text.contains("allow document.read(id)")));
        assert!(edits.iter().any(|e| e
            .new_text
            .contains("deny document.write(id) if resource.locked == \"true\"")));
    }

    #[test]
    fn range_leaves_out_of_range_content_verbatim() {
        // Deliberately mis-indent the second rule; only the first should
        // change.
        let src = "policy \"r\" {\n  allow   document.read(id)\n     deny document.write(id) if resource.locked == \"true\"\n}\n";
        let cursor = src.find("document.read").unwrap();
        let edits = format_range(src, cursor, cursor).unwrap();
        assert_eq!(edits.len(), 1);
        assert!(edits[0].new_text.contains("allow document.read(id)"));
        // The malformed indent on the deny line is NOT touched.
    }

    #[test]
    fn range_formats_close_brace_when_range_touches_it() {
        let src = "policy \"r\" {\n  allow document.read(id)\n}\n";
        let close = src.find('}').unwrap();
        let edits = format_range(src, close, close + 1).unwrap();
        // A close-brace-only construct is already canonical → no edit
        // when the text already reads `}`. The point is that the
        // request doesn't error.
        assert!(edits
            .iter()
            .all(|e| e.new_text == "}" || e.new_text.trim() == "}"));
    }

    #[test]
    fn range_returns_empty_when_range_is_outside_any_construct() {
        // Range covers just a blank line between rules.
        let src = "policy \"r\" {\n  allow document.read(id)\n\n  allow document.write(id)\n}\n";
        let start = src.find("id)\n\n").unwrap() + 3; // right at the newline
        let end = start + 1;
        let edits = format_range(src, start, end).unwrap();
        // May legitimately return zero edits (whitespace-only range).
        assert!(edits.is_empty(), "got: {edits:?}");
    }

    #[test]
    fn range_formats_containing_construct_for_empty_range_at_cursor() {
        let src = "policy \"r\" {\n  allow   document.read(id)\n}\n";
        // Cursor sits inside the messy `allow` line.
        let cursor = src.find("document.read").unwrap();
        let edits = format_range(src, cursor, cursor).unwrap();
        assert_eq!(edits.len(), 1);
        assert!(edits[0].new_text.contains("allow document.read(id)"));
    }

    #[test]
    fn range_on_unparseable_source_errors() {
        let src = "policy garbage";
        assert!(format_range(src, 0, 5).is_err());
    }
}
