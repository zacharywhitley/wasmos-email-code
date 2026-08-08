//! Semantic validation for the visualization IR.
//!
//! The validator runs after parsing produces an `ast::Visualization`
//! and BEFORE the compiler lowers to a `CompiledVisualization`. It
//! surfaces the four rejection classes the D-018 §Follows-from
//! Phase-3 bullet names:
//!
//! - Marks reference undefined columns → `UndefinedColumn`.
//! - Style refers to an undeclared role → `UnknownRole`.
//! - Mark type not in the vocabulary → this can only fire if a
//!   consumer constructs an AST directly; the parser catches it
//!   first.
//! - Cyclic source references → currently impossible because source
//!   blocks don't cross-reference; the check is present for the
//!   Phase-4 federation shape and reports `CyclicSource` when a
//!   future source-block form introduces it.
//!
//! Plus a handful of intent-shaped extras that fell out of the
//! design constraints:
//!
//! - **`role fn on non-existent column`** — `chart-categorical(name)`
//!   must reference a declared column.
//! - **`unknown mark channel`** — a channel keyword the mark type
//!   doesn't accept.
//! - **`unknown chart-palette role`** — a role name not in the
//!   caller-supplied catalog.

use crate::ast::{
    Dashboard, InteractionAction, InteractionEvent, MarkType, MarkValue, Span, Visualization,
};
use std::collections::{HashMap, HashSet};

/// The set of role names the caller considers valid. Matches the
/// chart-palette role IDs shipped in `docs/styling-ir/roles.md`
/// ("chart.categorical", "chart.axis-line", …). The viz IR uses
/// hyphenated aliases (`chart-categorical`, `chart-axis-line`) at
/// the surface, so the validator normalises both spellings.
#[derive(Debug, Clone, Default)]
pub struct ChartPaletteRoles {
    roles: HashSet<String>,
}

impl ChartPaletteRoles {
    /// The Phase-3 seed set. Mirrors the five entries under the
    /// "Chart palette" heading in `docs/styling-ir/roles.md`; matches
    /// the constants the Rust styling-IR crate ships under
    /// `wasmos_styling_ir::roles::RoleFamily::ChartPalette`.
    #[must_use]
    pub fn seed() -> Self {
        let mut roles = HashSet::new();
        for r in [
            "chart-categorical",
            "chart-sequential",
            "chart-diverging",
            "chart-axis-line",
            "chart-grid",
        ] {
            roles.insert(r.to_string());
        }
        Self { roles }
    }

    #[must_use]
    pub fn contains(&self, role: &str) -> bool {
        self.roles.contains(role)
    }

    pub fn insert(&mut self, role: impl Into<String>) {
        self.roles.insert(role.into());
    }
}

/// A semantic-validation error. Rendered like the parse error so
/// downstream editor tooling can point at the offending source span.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidateError {
    pub kind: ValidateErrorKind,
    pub message: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidateErrorKind {
    UndefinedColumn,
    UnknownRole,
    UnknownChannel,
    UnknownMarkType,
    CyclicSource,
    DuplicateColumn,
    DuplicateSource,
    NoMarks,
    NoSource,
    // Dashboard-scope validate errors.
    UndefinedVisualizationRef,
    UndefinedSelectionTarget,
    DuplicatePanelTitle,
    EmptyFilterOptions,
    FilterDefaultNotInOptions,
    NoPanels,
}

impl ValidateError {
    #[must_use]
    pub fn display(&self, source: &str) -> String {
        let (line, col) = span_to_line_col(source, self.span.start);
        format!(
            "validate error at line {line}, column {col}: {}",
            self.message
        )
    }
}

impl std::fmt::Display for ValidateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "validate error: {}", self.message)
    }
}

impl std::error::Error for ValidateError {}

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

/// Validate a parsed visualization against the caller-supplied role
/// catalog. Returns an ordered list of errors, all discovered in one
/// pass — the compiler expects to see every failure at once, not
/// one-at-a-time.
///
/// # Errors
///
/// Returns a non-empty `Vec<ValidateError>` when any semantic rule
/// fails. The `Ok(())` return means every rule passed.
pub fn validate(viz: &Visualization, roles: &ChartPaletteRoles) -> Result<(), Vec<ValidateError>> {
    let mut errors = Vec::new();

    // Structural minima — a visualization with no sources or no marks
    // renders to nothing; catch it here rather than at the compiler.
    if viz.sources.is_empty() {
        errors.push(ValidateError {
            kind: ValidateErrorKind::NoSource,
            message: "visualization has no source block".into(),
            span: viz.span,
        });
    }
    if viz.marks.as_ref().map_or(true, |m| m.marks.is_empty()) {
        errors.push(ValidateError {
            kind: ValidateErrorKind::NoMarks,
            message: "visualization has no marks".into(),
            span: viz.span,
        });
    }

    // Build the column → source index for cross-lookups. Duplicate
    // column names within a source are illegal; duplicate column names
    // ACROSS sources are allowed (multiple sources may share a schema
    // shape).
    let mut columns_by_source: HashMap<&str, HashMap<&str, Span>> = HashMap::new();
    let mut all_columns: HashSet<&str> = HashSet::new();
    let mut seen_sources: HashSet<&str> = HashSet::new();
    for src in &viz.sources {
        if !seen_sources.insert(&src.name) {
            errors.push(ValidateError {
                kind: ValidateErrorKind::DuplicateSource,
                message: format!("duplicate source name '{}'", src.name),
                span: src.name_span,
            });
        }
        let mut cols: HashMap<&str, Span> = HashMap::new();
        for col in &src.columns {
            if cols.insert(&col.name, col.name_span).is_some() {
                errors.push(ValidateError {
                    kind: ValidateErrorKind::DuplicateColumn,
                    message: format!("duplicate column '{}' in source '{}'", col.name, src.name),
                    span: col.name_span,
                });
            }
            all_columns.insert(&col.name);
        }
        columns_by_source.insert(&src.name, cols);
    }

    // Marks: each binding references a column or a role-fn arg column.
    if let Some(marks) = &viz.marks {
        for mark in &marks.marks {
            let allowed_channels = channels_for_mark(mark.mark_type);
            for binding in &mark.bindings {
                if !allowed_channels.contains(&binding.channel.as_str()) {
                    errors.push(ValidateError {
                        kind: ValidateErrorKind::UnknownChannel,
                        message: format!(
                            "channel '{}' is not valid for mark '{}'; allowed: {}",
                            binding.channel,
                            mark.mark_type.as_str(),
                            allowed_channels.join(", ")
                        ),
                        span: binding.channel_span,
                    });
                }
                match &binding.value {
                    MarkValue::Column { name, span } => {
                        if !all_columns.contains(name.as_str()) {
                            errors.push(ValidateError {
                                kind: ValidateErrorKind::UndefinedColumn,
                                message: format!("mark references undefined column '{name}'"),
                                span: *span,
                            });
                        }
                    }
                    MarkValue::RoleFn {
                        name,
                        arg_column,
                        arg_span,
                        name_span,
                        ..
                    } => {
                        if !roles.contains(name) {
                            errors.push(ValidateError {
                                kind: ValidateErrorKind::UnknownRole,
                                message: format!(
                                    "unknown chart-palette role '{name}'; not in the catalog"
                                ),
                                span: *name_span,
                            });
                        }
                        if !all_columns.contains(arg_column.as_str()) {
                            errors.push(ValidateError {
                                kind: ValidateErrorKind::UndefinedColumn,
                                message: format!(
                                    "role function references undefined column '{arg_column}'"
                                ),
                                span: *arg_span,
                            });
                        }
                    }
                }
            }
        }
    }

    // Style axes: each axis-role name must be a chart-palette role.
    if let Some(style) = &viz.style {
        if let Some(axes) = &style.axes {
            for role in &axes.roles {
                if !roles.contains(&role.name) {
                    errors.push(ValidateError {
                        kind: ValidateErrorKind::UnknownRole,
                        message: format!(
                            "unknown chart-palette role '{}'; not in the catalog",
                            role.name
                        ),
                        span: role.span,
                    });
                }
            }
        }
    }

    // Interactions: parser already gates event + action names, but
    // catch degenerate combinations (`brush: highlight-mark` — a
    // brush without emit-selection is a no-op semantically). This is
    // a WARN in most designers' minds but a hard ERROR here so the
    // Phase-3 grammar remains tight.
    if let Some(inters) = &viz.interactions {
        for i in &inters.interactions {
            if i.event == InteractionEvent::Brush && i.action != InteractionAction::EmitSelection {
                errors.push(ValidateError {
                    kind: ValidateErrorKind::UnknownChannel,
                    message: format!(
                        "brush interaction must use 'emit-selection' (got '{}')",
                        i.action.as_str()
                    ),
                    span: i.span,
                });
            }
        }
    }

    // Cyclic source references — placeholder for Phase-4's
    // cross-source federation. Today source blocks don't refer to
    // each other, so no cycle is possible; the check returns without
    // adding an error but keeps the enum variant reserved.
    check_cyclic_sources(viz, &mut errors);

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Validate a parsed dashboard against a set of known visualization
/// reference names. Returns every failure in one pass — same shape as
/// [`validate`] for visualizations.
///
/// `known_viz_refs` is the caller-supplied resolver's known-names
/// set: every panel's `visualization <name>` clause is checked
/// against this set (unresolved references are rejected as
/// [`ValidateErrorKind::UndefinedVisualizationRef`]).
///
/// The dashboard's own `import "..." as name` clauses are folded
/// into the known-names set BEFORE reference-resolution: an import
/// under alias `latency` implicitly makes `latency` a valid ref
/// even if the caller did not include it. The compiler is
/// responsible for supplying the actual compiled shape at manifest
/// build time.
///
/// # Errors
///
/// Returns a non-empty `Vec<ValidateError>` when any semantic rule
/// fails.
pub fn validate_dashboard<S: std::hash::BuildHasher>(
    dashboard: &Dashboard,
    known_viz_refs: &HashSet<String, S>,
) -> Result<(), Vec<ValidateError>> {
    let mut errors = Vec::new();

    // Structural minimum — a dashboard with no panels is inert.
    if dashboard.panels.is_empty() {
        errors.push(ValidateError {
            kind: ValidateErrorKind::NoPanels,
            message: "dashboard has no panels".into(),
            span: dashboard.span,
        });
    }

    // Merge caller-supplied names with the dashboard's own import
    // aliases. Imports win nothing — the alias just adds a valid
    // ref name; there is no shadowing check because the caller's
    // set is the authoritative registry.
    let mut effective_refs: HashSet<&str> = HashSet::new();
    for r in known_viz_refs {
        effective_refs.insert(r.as_str());
    }
    for imp in &dashboard.imports {
        effective_refs.insert(imp.alias.as_str());
    }

    // Filters — options must be non-empty AND the default must be in
    // the options list.
    for f in &dashboard.filters {
        if f.options.is_empty() {
            errors.push(ValidateError {
                kind: ValidateErrorKind::EmptyFilterOptions,
                message: format!("filter '{}' has no options", f.name),
                span: f.options_span,
            });
        } else if !f.options.iter().any(|o| o == &f.default) {
            errors.push(ValidateError {
                kind: ValidateErrorKind::FilterDefaultNotInOptions,
                message: format!(
                    "filter '{}' default '{}' is not in options list",
                    f.name, f.default
                ),
                span: f.default_span,
            });
        }
    }

    // Panels — walk twice. First pass: build the title→span map for
    // duplicate detection + selection-link target resolution. Second
    // pass: validate each panel.
    let mut titles: HashMap<&str, Span> = HashMap::new();
    for p in &dashboard.panels {
        if let Some(&prev) = titles.get(p.title.as_str()) {
            errors.push(ValidateError {
                kind: ValidateErrorKind::DuplicatePanelTitle,
                message: format!("duplicate panel title '{}'", p.title),
                span: p.title_span,
            });
            let _ = prev;
        } else {
            titles.insert(p.title.as_str(), p.title_span);
        }
    }

    for p in &dashboard.panels {
        if !effective_refs.contains(p.visualization_ref.as_str()) {
            errors.push(ValidateError {
                kind: ValidateErrorKind::UndefinedVisualizationRef,
                message: format!(
                    "panel '{}' references undefined visualization '{}' (add an `import \"...\" as {}` clause or register the name with the compiler resolver)",
                    p.title, p.visualization_ref, p.visualization_ref
                ),
                span: p.visualization_ref_span,
            });
        }
        for link in &p.selection_links {
            if !titles.contains_key(link.target.as_str()) {
                errors.push(ValidateError {
                    kind: ValidateErrorKind::UndefinedSelectionTarget,
                    message: format!(
                        "selection-link target '{}' does not match any panel title in dashboard '{}'",
                        link.target, dashboard.name
                    ),
                    span: link.target_span,
                });
            }
            if link.target == p.title {
                errors.push(ValidateError {
                    kind: ValidateErrorKind::UndefinedSelectionTarget,
                    message: format!(
                        "selection-link target '{}' is the same panel — self-links are not permitted",
                        link.target
                    ),
                    span: link.target_span,
                });
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Return the allowed encoding channels for a mark type. Mirrors
/// `docs/viz-ir/marks.md`; adding a channel here without updating
/// that doc is a review violation.
fn channels_for_mark(mark: MarkType) -> Vec<&'static str> {
    match mark {
        MarkType::Bar | MarkType::Area => {
            vec!["x", "y", "fill", "stroke"]
        }
        MarkType::Line => vec!["x", "y", "stroke", "size"],
        MarkType::Scatter | MarkType::Point => {
            vec!["x", "y", "fill", "stroke", "size", "shape"]
        }
        MarkType::Arc => vec!["angle", "radius", "fill", "stroke"],
    }
}

fn check_cyclic_sources(_viz: &Visualization, _errors: &mut Vec<ValidateError>) {
    // Phase-3 sources are leaves — no cross-reference syntax exists.
    // Phase-4's federation form (`source foo { from: bar }`) would
    // land here as a Tarjan SCC over the reference graph. The check
    // is a placeholder so downstream code has a stable seam.
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    fn viz(src: &str) -> Visualization {
        parse(src).expect("parse")
    }

    fn expect_err(v: &Visualization) -> Vec<ValidateError> {
        validate(v, &ChartPaletteRoles::seed()).expect_err("should fail")
    }

    #[test]
    fn accepts_the_headline_example() {
        let v = viz(r#"visualization "r" {
                source d {
                    query: "s"
                    columns: [bucket: temporal, service: string, latency: number]
                }
                marks {
                    bar { x: bucket, y: latency, fill: chart-categorical(service) }
                }
                interactions { hover: highlight-mark, click: emit-selection }
                style { padding: 24, axes { chart-axis-line, chart-grid } }
            }"#);
        validate(&v, &ChartPaletteRoles::seed()).expect("ok");
    }

    #[test]
    fn accepts_multiple_marks() {
        let v = viz(r#"visualization "m" {
                source d { query: "s" columns: [x: number, y: number, s: string] }
                marks {
                    bar { x: x, y: y, fill: chart-categorical(s) }
                    line { x: x, y: y, stroke: chart-categorical(s) }
                    scatter { x: x, y: y }
                }
            }"#);
        validate(&v, &ChartPaletteRoles::seed()).expect("ok");
    }

    #[test]
    fn rejects_undefined_column_in_binding() {
        let v = viz(r#"visualization "u" {
                source d { query: "s" columns: [a: number] }
                marks { point { x: not_a_column } }
            }"#);
        let errs = expect_err(&v);
        assert!(errs
            .iter()
            .any(|e| e.kind == ValidateErrorKind::UndefinedColumn));
    }

    #[test]
    fn rejects_undefined_column_in_role_fn() {
        let v = viz(r#"visualization "u" {
                source d { query: "s" columns: [a: number] }
                marks { bar { x: a, fill: chart-categorical(missing) } }
            }"#);
        let errs = expect_err(&v);
        assert!(errs
            .iter()
            .any(|e| e.kind == ValidateErrorKind::UndefinedColumn));
    }

    #[test]
    fn rejects_unknown_role_in_role_fn() {
        let v = viz(r#"visualization "u" {
                source d { query: "s" columns: [a: number] }
                marks { bar { x: a, fill: chart-nonsense(a) } }
            }"#);
        let errs = expect_err(&v);
        assert!(errs
            .iter()
            .any(|e| e.kind == ValidateErrorKind::UnknownRole));
    }

    #[test]
    fn rejects_unknown_role_in_style_axes() {
        let v = viz(r#"visualization "u" {
                source d { query: "s" columns: [a: number] }
                marks { point { x: a } }
                style { axes { chart-not-a-role } }
            }"#);
        let errs = expect_err(&v);
        assert!(errs
            .iter()
            .any(|e| e.kind == ValidateErrorKind::UnknownRole));
    }

    #[test]
    fn rejects_unknown_channel_for_mark() {
        let v = viz(r#"visualization "u" {
                source d { query: "s" columns: [a: number] }
                marks { bar { angle: a } }
            }"#);
        let errs = expect_err(&v);
        assert!(errs
            .iter()
            .any(|e| e.kind == ValidateErrorKind::UnknownChannel));
    }

    #[test]
    fn rejects_duplicate_source_names() {
        let v = viz(r#"visualization "d" {
                source a { query: "1" columns: [x: number] }
                source a { query: "2" columns: [y: number] }
                marks { point { x: x } }
            }"#);
        let errs = expect_err(&v);
        assert!(errs
            .iter()
            .any(|e| e.kind == ValidateErrorKind::DuplicateSource));
    }

    #[test]
    fn rejects_duplicate_columns_in_a_source() {
        let v = viz(r#"visualization "d" {
                source a { query: "1" columns: [x: number, x: string] }
                marks { point { x: x } }
            }"#);
        let errs = expect_err(&v);
        assert!(errs
            .iter()
            .any(|e| e.kind == ValidateErrorKind::DuplicateColumn));
    }

    #[test]
    fn rejects_visualization_with_no_source() {
        let v = viz(r#"visualization "e" { marks { point { x: x } } }"#);
        let errs = expect_err(&v);
        assert!(errs.iter().any(|e| e.kind == ValidateErrorKind::NoSource));
    }

    #[test]
    fn rejects_visualization_with_no_marks() {
        let v = viz(r#"visualization "e" {
                source d { query: "s" columns: [x: number] }
            }"#);
        let errs = expect_err(&v);
        assert!(errs.iter().any(|e| e.kind == ValidateErrorKind::NoMarks));
    }

    #[test]
    fn rejects_brush_with_wrong_action() {
        let v = viz(r#"visualization "b" {
                source d { query: "s" columns: [x: number] }
                marks { point { x: x } }
                interactions { brush: highlight-mark }
            }"#);
        let errs = expect_err(&v);
        assert!(!errs.is_empty());
    }

    #[test]
    fn accepts_seed_role_catalog_names() {
        let seed = ChartPaletteRoles::seed();
        for r in [
            "chart-categorical",
            "chart-sequential",
            "chart-diverging",
            "chart-axis-line",
            "chart-grid",
        ] {
            assert!(seed.contains(r), "seed missing {r}");
        }
        assert!(!seed.contains("chart-imaginary"));
    }

    // ---------------------------------------------------------------
    // Dashboard validation tests.
    // ---------------------------------------------------------------

    use crate::ast::Dashboard;
    use crate::ast::TopLevel;
    use crate::parser::parse_top_level;

    fn dashboard(src: &str) -> Dashboard {
        match parse_top_level(src).expect("parse") {
            TopLevel::Dashboard(d) => d,
            TopLevel::Visualization(_) => panic!("expected dashboard"),
        }
    }

    fn refs(names: &[&str]) -> HashSet<String> {
        names.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn accepts_headline_dashboard() {
        let d = dashboard(
            r#"dashboard "engineering-metrics" version "1.0.0" {
                require role in ("engineer", "manager", "admin")
                filter time-range {
                    default: "last-24h"
                    options: ["last-1h", "last-24h", "last-7d", "last-30d"]
                }
                panel "Revenue" {
                    require role in ("manager", "admin")
                    visualization revenue-by-region
                }
                panel "Latency p99" { visualization latency-p99 }
                panel "Error rate" { visualization error-rate }
                panel "Top errors" {
                    visualization top-errors-table
                    link selection to "Error rate"
                }
            }"#,
        );
        validate_dashboard(
            &d,
            &refs(&[
                "revenue-by-region",
                "latency-p99",
                "error-rate",
                "top-errors-table",
            ]),
        )
        .expect("ok");
    }

    #[test]
    fn rejects_undefined_visualization_ref() {
        let d = dashboard(
            r#"dashboard "d" {
                panel "p" { visualization missing-viz }
            }"#,
        );
        let errs = validate_dashboard(&d, &refs(&[])).expect_err("should fail");
        assert!(errs
            .iter()
            .any(|e| e.kind == ValidateErrorKind::UndefinedVisualizationRef));
    }

    #[test]
    fn imports_add_to_known_refs() {
        // A panel that references an import-alias name resolves
        // without the caller registering the alias explicitly.
        let d = dashboard(
            r#"dashboard "d" {
                import "panels/latency.viz" as latency
                panel "L" { visualization latency }
            }"#,
        );
        validate_dashboard(&d, &refs(&[])).expect("ok");
    }

    #[test]
    fn rejects_selection_link_to_nonexistent_panel() {
        let d = dashboard(
            r#"dashboard "d" {
                panel "p" {
                    visualization v
                    link selection to "nowhere"
                }
            }"#,
        );
        let errs = validate_dashboard(&d, &refs(&["v"])).expect_err("should fail");
        assert!(errs
            .iter()
            .any(|e| e.kind == ValidateErrorKind::UndefinedSelectionTarget));
    }

    #[test]
    fn rejects_self_selection_link() {
        let d = dashboard(
            r#"dashboard "d" {
                panel "P" {
                    visualization v
                    link selection to "P"
                }
            }"#,
        );
        let errs = validate_dashboard(&d, &refs(&["v"])).expect_err("should fail");
        assert!(errs
            .iter()
            .any(|e| e.kind == ValidateErrorKind::UndefinedSelectionTarget));
    }

    #[test]
    fn rejects_duplicate_panel_titles() {
        let d = dashboard(
            r#"dashboard "d" {
                panel "same" { visualization v }
                panel "same" { visualization v }
            }"#,
        );
        let errs = validate_dashboard(&d, &refs(&["v"])).expect_err("should fail");
        assert!(errs
            .iter()
            .any(|e| e.kind == ValidateErrorKind::DuplicatePanelTitle));
    }

    #[test]
    fn rejects_filter_with_empty_options() {
        let d = dashboard(
            r#"dashboard "d" {
                filter f { default: "a", options: [] }
                panel "p" { visualization v }
            }"#,
        );
        let errs = validate_dashboard(&d, &refs(&["v"])).expect_err("should fail");
        assert!(errs
            .iter()
            .any(|e| e.kind == ValidateErrorKind::EmptyFilterOptions));
    }

    #[test]
    fn rejects_filter_default_not_in_options() {
        let d = dashboard(
            r#"dashboard "d" {
                filter f { default: "z", options: ["a", "b"] }
                panel "p" { visualization v }
            }"#,
        );
        let errs = validate_dashboard(&d, &refs(&["v"])).expect_err("should fail");
        assert!(errs
            .iter()
            .any(|e| e.kind == ValidateErrorKind::FilterDefaultNotInOptions));
    }

    #[test]
    fn rejects_dashboard_with_no_panels() {
        let d = dashboard(
            r#"dashboard "d" {
                filter f { default: "a", options: ["a"] }
            }"#,
        );
        let errs = validate_dashboard(&d, &refs(&[])).expect_err("should fail");
        assert!(errs.iter().any(|e| e.kind == ValidateErrorKind::NoPanels));
    }

    #[test]
    fn accepts_selection_link_to_valid_panel() {
        let d = dashboard(
            r#"dashboard "d" {
                panel "A" { visualization v }
                panel "B" {
                    visualization v
                    link selection to "A"
                }
            }"#,
        );
        validate_dashboard(&d, &refs(&["v"])).expect("ok");
    }

    #[test]
    fn dashboard_validate_reports_all_errors_in_one_pass() {
        let d = dashboard(
            r#"dashboard "d" {
                filter f { default: "z", options: ["a"] }
                panel "same" { visualization missing-a }
                panel "same" {
                    visualization missing-b
                    link selection to "nowhere"
                }
            }"#,
        );
        let errs = validate_dashboard(&d, &refs(&[])).expect_err("should fail");
        // At least: duplicate title + 2 undefined refs + selection
        // target + default not in options = 5 distinct errors.
        assert!(errs.len() >= 5, "got only {} errors: {errs:?}", errs.len());
    }
}
