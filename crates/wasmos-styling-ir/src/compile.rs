// Compiler + validation surface. Full implementation lands in the
// commit that follows the parser drop; this stub declares the public
// types the crate re-exports so downstream consumers can code against
// stable names.

use crate::ast::Span;
use std::collections::BTreeMap;

/// A compile error, span-tagged for editor integration.
#[derive(Debug, Clone, PartialEq)]
pub struct CompileError {
    pub message: String,
    pub span: Span,
    pub source: Option<String>,
}

impl CompileError {
    pub fn new(message: impl Into<String>, span: Span) -> Self {
        Self {
            message: message.into(),
            span,
            source: None,
        }
    }

    /// Render a human-readable diagnostic against the source file.
    pub fn display(&self, source: &str) -> String {
        let (line, col) = span_to_line_col(source, self.span.start);
        let src_label = self
            .source
            .as_deref()
            .map(|s| format!(" [{s}]"))
            .unwrap_or_default();
        format!(
            "compile error at line {line}, column {col}{src_label}: {}",
            self.message
        )
    }
}

fn span_to_line_col(source: &str, offset: usize) -> (usize, usize) {
    let mut line = 1usize;
    let mut col = 1usize;
    for (i, ch) in source.char_indices() {
        if i >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "compile error: {}", self.message)
    }
}
impl std::error::Error for CompileError {}

/// The compile result: a bundle of resolved style rules or a list of
/// diagnostics.
pub type CompileResult = Result<ResolvedBundle, Vec<CompileError>>;

/// A resolved bundle, backend-neutral. The CSS backend + SSR backend
/// each read this shape and lower it to their own emit format.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedBundle {
    /// One entry per style rule that was compiled.
    pub styles: Vec<ResolvedStyle>,
    /// The theme this bundle was resolved against. Tokens are kept in
    /// insertion order so bundle output is deterministic.
    pub theme_name: String,
    pub theme_tokens: BTreeMap<String, String>,
    /// Contrast findings for downstream reporting.
    pub contrast_report: Vec<ContrastFinding>,
}

/// A single resolved style rule.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedStyle {
    pub component: String,
    pub part: String,
    pub variant: Option<(String, String)>,
    pub role: Option<String>,
    /// Static (non-state) properties, applied to every state.
    pub base: Vec<ResolvedProperty>,
    /// One `ResolvedState` per state block.
    pub states: Vec<ResolvedState>,
    /// Extension blocks — carried opaque to the compiler; the CSS
    /// backend interprets `extension web` and drops the rest.
    pub extensions: Vec<crate::ast::ExtensionBlock>,
}

/// A resolved state.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedState {
    pub name: crate::ast::StateName,
    /// One `ResolvedProperty` per state-declaration.
    pub properties: Vec<ResolvedProperty>,
}

/// A single resolved property. `kind` names WHAT the property is
/// (colour surface, foreground colour, elevation, ...), `token_name`
/// names the theme-token the CSS backend should reference via
/// `var(--vela-<token-name-slug>)`.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedProperty {
    pub axis: crate::ast::AxisName,
    /// The kind of resolved value.
    pub kind: PropertyKind,
    /// Original span in the source.
    pub span: Span,
}

/// The kind of resolved value: a token lookup, a role reference, or a
/// literal keyword.
#[derive(Debug, Clone, PartialEq)]
pub enum PropertyKind {
    /// Reference a theme token by name (e.g. `color.accent`).
    Token { name: String, resolved: String },
    /// Reference a role catalog entry (e.g. `focus.strong`).
    Role { id: String, resolved: String },
    /// A reserved literal (`none`, `blocked`, `allowed`).
    Literal(&'static str),
}

/// A single (fg, bg) contrast pair found during validation.
#[derive(Debug, Clone, PartialEq)]
pub struct ContrastFinding {
    pub component: String,
    pub part: String,
    pub state: crate::ast::StateName,
    pub foreground_role: String,
    pub background_role: String,
    pub foreground_value: String,
    pub background_value: String,
    pub ratio: f64,
    pub threshold: f64,
    pub passes: bool,
}
