//! Compiler for the visualization IR.
//!
//! Consumes a parsed [`crate::ast::Visualization`] and a role catalog,
//! runs [`crate::validate::validate`], then lowers to a
//! [`CompiledVisualization`] — a backend-neutral, JSON-round-trippable
//! shape the D3 `<vela-chart>` renderer AND any peer canvas / WebGL
//! / terminal backend consumes verbatim.
//!
//! The compile output is structurally close to the `wasmos:viz/
//! visualization`-shape but adds three things the WIT interface
//! deliberately does NOT carry (per the D-018 property 1 split):
//!
//! - **Mark descriptors.** The WIT says nothing about chart type;
//!   the compiler tells the renderer which mark to draw.
//! - **Encoding bindings.** Which column drives which axis / colour
//!   scale — again a renderer concern the WIT surface omits.
//! - **Chart-palette role resolution.** Every colour reference
//!   already looked up in the caller-supplied catalog; the renderer
//!   consumes named palette slots, not raw hex.
//!
//! The IR itself never carries raw hex; the renderer resolves the
//! named palette slot against its bound theme.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

use crate::ast::{
    ColumnType, Dashboard, InteractionAction, InteractionDecl, InteractionEvent, MarkBinding,
    MarkDecl, MarkType, MarkValue, SourceBlock, StyleBlock, Visualization,
};
use crate::validate::{validate, validate_dashboard, ChartPaletteRoles, ValidateError};

/// A compile error — union of parser, validation, and lower-time
/// diagnostics. The compiler runs validation first and short-circuits
/// on any error, so a `CompileError::Semantic(errs)` variant carries
/// the full validation harvest.
#[derive(Debug, Clone, PartialEq)]
pub enum CompileError {
    Semantic(Vec<ValidateError>),
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Semantic(errs) => {
                write!(f, "compile failed: {} semantic error(s)", errs.len())
            }
        }
    }
}

impl std::error::Error for CompileError {}

/// The compile result.
pub type CompileResult = Result<CompiledVisualization, CompileError>;

/// Top-level compiled shape. Serializable → the CLI writes it as
/// pretty-printed JSON the JS wrapper (`@wasmos/visualization-ir`)
/// consumes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledVisualization {
    pub name: String,
    pub sources: Vec<CompiledSource>,
    pub marks: Vec<CompiledMark>,
    pub interactions: Vec<CompiledInteraction>,
    pub style: CompiledStyle,
    /// The set of role names any mark or style rule referenced.
    /// Emitted as a top-level list so a renderer / theme-binding
    /// layer can precompute the palette without walking every mark.
    pub required_roles: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledSource {
    pub name: String,
    /// The SQL verbatim — the D-018 Phase-2 `wasmos:dataset/query-spec`
    /// consumer wraps this and either issues it against DuckDB or
    /// against a mock provider.
    pub query: String,
    pub columns: Vec<CompiledColumn>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledColumn {
    pub name: String,
    /// Matches `wasmos:viz/visualization#column-type` — `string` /
    /// `number` / `boolean` / `temporal`. The compiler downcases the
    /// name to give a stable JSON representation regardless of the
    /// AST enum's Rust identifier casing.
    pub column_type: String,
}

/// One rendered mark. Mirrors the shape a `<vela-chart>` renderer
/// consumes: a mark type + encoding bindings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledMark {
    /// One of `bar` / `line` / `scatter` / `area` / `point` / `arc`.
    #[serde(rename = "type")]
    pub mark_type: String,
    pub encodings: Vec<CompiledEncoding>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledEncoding {
    /// The renderer channel: `x`, `y`, `fill`, `stroke`, `size`,
    /// `shape`, `angle`, `radius`.
    pub channel: String,
    pub value: CompiledEncodingValue,
}

/// Either a column reference (the renderer looks up per-row values)
/// or a role-scale reference (the renderer builds a scale keyed on
/// the column and colours each mark by scale(column-value)).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CompiledEncodingValue {
    /// Simple column reference — the renderer reads
    /// `dataset.rows[i].cells[<column-index>]` for the i-th mark.
    #[serde(rename = "column")]
    Column { column: String },
    /// Role-driven scale. `role` is one of the seed chart-palette
    /// role names; `domainColumn` is the column that supplies the
    /// scale's domain.
    #[serde(rename = "role")]
    Role { role: String, domain_column: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledInteraction {
    /// `hover` / `click` / `brush`.
    pub event: String,
    /// `highlight-mark` / `emit-selection`.
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CompiledStyle {
    pub padding: Option<f64>,
    pub axis_roles: Vec<String>,
}

/// Compile a parsed visualization. Runs validation first and returns
/// every failure at once; a successful compile produces a
/// deterministic, serialisable [`CompiledVisualization`].
///
/// # Errors
///
/// Returns [`CompileError::Semantic`] wrapping the full
/// [`validate`] harvest on any validation failure.
pub fn compile(viz: &Visualization, roles: &ChartPaletteRoles) -> CompileResult {
    validate(viz, roles).map_err(CompileError::Semantic)?;

    let sources: Vec<CompiledSource> = viz.sources.iter().map(lower_source).collect();
    let mut required_roles: Vec<String> = Vec::new();
    let marks: Vec<CompiledMark> = if let Some(m) = &viz.marks {
        m.marks
            .iter()
            .map(|d| lower_mark(d, &mut required_roles))
            .collect()
    } else {
        Vec::new()
    };
    let interactions: Vec<CompiledInteraction> = viz
        .interactions
        .as_ref()
        .map(|b| b.interactions.iter().map(lower_interaction).collect())
        .unwrap_or_default();
    let style = viz
        .style
        .as_ref()
        .map(|s| lower_style(s, &mut required_roles))
        .unwrap_or_default();

    // Deduplicate + sort so the field is deterministic across runs.
    required_roles.sort();
    required_roles.dedup();

    Ok(CompiledVisualization {
        name: viz.name.clone(),
        sources,
        marks,
        interactions,
        style,
        required_roles,
    })
}

fn lower_source(s: &SourceBlock) -> CompiledSource {
    CompiledSource {
        name: s.name.clone(),
        query: s.query.clone(),
        columns: s
            .columns
            .iter()
            .map(|c| CompiledColumn {
                name: c.name.clone(),
                column_type: column_type_str(c.column_type).to_string(),
            })
            .collect(),
    }
}

fn column_type_str(t: ColumnType) -> &'static str {
    t.as_str()
}

fn lower_mark(m: &MarkDecl, required_roles: &mut Vec<String>) -> CompiledMark {
    let encodings = m
        .bindings
        .iter()
        .map(|b| lower_binding(b, required_roles))
        .collect();
    CompiledMark {
        mark_type: mark_type_str(m.mark_type).to_string(),
        encodings,
    }
}

fn mark_type_str(m: MarkType) -> &'static str {
    m.as_str()
}

fn lower_binding(b: &MarkBinding, required_roles: &mut Vec<String>) -> CompiledEncoding {
    let value = match &b.value {
        MarkValue::Column { name, .. } => CompiledEncodingValue::Column {
            column: name.clone(),
        },
        MarkValue::RoleFn {
            name, arg_column, ..
        } => {
            required_roles.push(name.clone());
            CompiledEncodingValue::Role {
                role: name.clone(),
                domain_column: arg_column.clone(),
            }
        }
    };
    CompiledEncoding {
        channel: b.channel.clone(),
        value,
    }
}

fn lower_interaction(i: &InteractionDecl) -> CompiledInteraction {
    CompiledInteraction {
        event: interaction_event_str(i.event).to_string(),
        action: interaction_action_str(i.action).to_string(),
    }
}

fn interaction_event_str(e: InteractionEvent) -> &'static str {
    e.as_str()
}

fn interaction_action_str(a: InteractionAction) -> &'static str {
    a.as_str()
}

// ---------------------------------------------------------------------
// Dashboard compilation — Phase-3 analytics-dashboard rewrite enabler.
//
// A `CompiledDashboard` is a MANIFEST — the coordination structure a
// runtime consumes. It carries:
//   - Each panel's compiled visualization config verbatim (the same
//     `wasmos:viz/visualization`-shape the standalone
//     `CompiledVisualization` emits — no extra layer).
//   - The shared filter cells' shapes (name / default / options).
//   - The selection-linking edges (source panel → target panel).
//   - Policy-shape `require role in (...)` authorization records —
//     both dashboard-scope and per-panel. Cross-references D-017;
//     the runtime evaluator consumes these against an
//     AuthorizationRequest's principal facet.
// ---------------------------------------------------------------------

/// The compiled dashboard manifest. Serializable → the CLI writes it
/// as `.dashboard.compiled.json` a JS-side runtime consumes.
///
/// The panels' `visualization` field carries the fully compiled
/// visualization config (identical shape to a standalone
/// `CompiledVisualization`) — no separate "just a name" indirection.
/// A runtime that pumps a dashboard iterates panels and instantiates
/// each panel's visualization directly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledDashboard {
    pub name: String,
    /// Optional `version "x.y.z"` header — metadata only in this
    /// landing, mirrors D-017 Phase-2 policy versions.
    pub version: Option<String>,
    /// Dashboard-scope `require role in (...)` clauses compiled to
    /// policy-shape authorization records. Gates the whole shell.
    pub dashboard_authorization: Vec<CompiledAuthorization>,
    /// Shared filter cells the runtime binds panels to.
    pub filters: Vec<CompiledFilter>,
    /// Panels — one entry per source-order panel.
    pub panels: Vec<CompiledPanel>,
    /// The selection graph — one edge per `link selection to "..."`
    /// clause. Panels are identified by title.
    pub selection_graph: Vec<CompiledSelectionEdge>,
    /// The set of all visualization-ref names referenced by any
    /// panel — the runtime uses this to precompute which sibling
    /// visualization configs it needs to load. Deterministic +
    /// deduplicated + sorted.
    pub referenced_visualizations: Vec<String>,
}

/// One compiled filter cell — name + default + options.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledFilter {
    pub name: String,
    pub default: String,
    pub options: Vec<String>,
}

/// One compiled panel. Carries the compiled visualization inline
/// PLUS the panel-scope authorization gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledPanel {
    /// The panel title — also its identity for selection linking.
    pub title: String,
    /// The bound visualization-ref name (post-resolution). Same
    /// spelling the source's `visualization <name>` clause uses.
    pub visualization_ref: String,
    /// The compiled visualization the panel renders. Identical
    /// shape to a standalone `CompiledVisualization`.
    pub visualization: CompiledVisualization,
    /// Panel-scope `require role in (...)` clauses compiled to
    /// policy-shape authorization records.
    pub authorization: Vec<CompiledAuthorization>,
}

/// A directed edge in the selection graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledSelectionEdge {
    /// The source panel title — the panel whose `link selection to`
    /// clause emitted this edge.
    pub from: String,
    /// The target panel title — the panel whose selection state is
    /// downstream of the source.
    pub to: String,
}

/// A compiled `require role in (...)` clause. The shape mirrors the
/// D-017 policy DSL's `AuthorizationRequest` predicate — a role-set
/// membership check against `principal.role`. A runtime evaluator
/// consumes this directly against a principal supplied by
/// `wasmos:auth/identity`.
///
/// The `predicate` field carries a stable prefix-form s-expression
/// (matching D-017's caveat wire format): `(in principal.role
/// (role-set "engineer" "manager" "admin"))`. A downstream verifier
/// that doesn't want the parsed structure can re-evaluate the
/// caveat string; the parsed `roles` field is the hot-path
/// representation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledAuthorization {
    /// The originating DSL clause — `"require role in (...)"`.
    /// Fixed; other authorization shapes in future landings would
    /// use different tags.
    pub kind: String,
    /// The role-set. Preserved in source order.
    pub roles: Vec<String>,
    /// Stable prefix-form s-expression a downstream FortuneCookie
    /// verifier re-evaluates without the compiler in scope.
    pub predicate: String,
}

/// Resolves a panel's `visualization <name>` reference to a compiled
/// visualization. The caller (typically the CLI) supplies the map;
/// it may combine sibling `.viz` files' compiled shapes with any
/// aliases established via the dashboard's `import` clauses.
///
/// The dashboard IR does NOT open the filesystem — that's the
/// caller's job. This trait is the seam.
pub trait DashboardResolver {
    /// Resolve a name (as it appears in a `visualization <name>`
    /// clause) to a compiled visualization. `None` → validate-time
    /// error surfaces as `UndefinedVisualizationRef`.
    fn resolve(&self, name: &str) -> Option<&CompiledVisualization>;

    /// Return every name this resolver knows. Validate uses this to
    /// build the effective known-names set (merged with the
    /// dashboard's own import aliases).
    fn known_names(&self) -> HashSet<String>;
}

/// Simple `HashMap`-backed resolver — the common case. The CLI
/// builds this by compiling every sibling `.viz` file it discovers.
#[derive(Debug, Default, Clone)]
pub struct MapDashboardResolver {
    map: HashMap<String, CompiledVisualization>,
}

impl MapDashboardResolver {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_entry(mut self, name: impl Into<String>, viz: CompiledVisualization) -> Self {
        self.map.insert(name.into(), viz);
        self
    }

    pub fn insert(&mut self, name: impl Into<String>, viz: CompiledVisualization) {
        self.map.insert(name.into(), viz);
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

impl DashboardResolver for MapDashboardResolver {
    fn resolve(&self, name: &str) -> Option<&CompiledVisualization> {
        self.map.get(name)
    }

    fn known_names(&self) -> HashSet<String> {
        self.map.keys().cloned().collect()
    }
}

/// Compile a parsed dashboard. Runs validation first (using
/// `resolver.known_names()` merged with the dashboard's own import
/// aliases as the reference-resolution set) and returns every
/// failure at once; a successful compile produces a deterministic
/// [`CompiledDashboard`] manifest.
///
/// # Errors
///
/// Returns [`CompileError::Semantic`] wrapping the full
/// [`validate_dashboard`] harvest on any validation failure. Also
/// wraps a synthesised `UndefinedVisualizationRef` error if the
/// resolver has an alias in its known-names set but returns `None`
/// on `resolve` — indicating a caller bug (the resolver's map and
/// its `known_names` are out of sync).
pub fn compile_dashboard(
    dashboard: &Dashboard,
    resolver: &dyn DashboardResolver,
) -> Result<CompiledDashboard, CompileError> {
    let known_names = resolver.known_names();
    validate_dashboard(dashboard, &known_names).map_err(CompileError::Semantic)?;

    let dashboard_authorization: Vec<CompiledAuthorization> = dashboard
        .requires
        .iter()
        .map(|r| lower_require(r.roles.iter()))
        .collect();

    let filters: Vec<CompiledFilter> = dashboard
        .filters
        .iter()
        .map(|f| CompiledFilter {
            name: f.name.clone(),
            default: f.default.clone(),
            options: f.options.clone(),
        })
        .collect();

    let mut panels: Vec<CompiledPanel> = Vec::with_capacity(dashboard.panels.len());
    let mut referenced_visualizations: Vec<String> = Vec::new();
    for panel in &dashboard.panels {
        let compiled_viz = resolver.resolve(&panel.visualization_ref).ok_or_else(|| {
            CompileError::Semantic(vec![ValidateError {
                kind: crate::validate::ValidateErrorKind::UndefinedVisualizationRef,
                message: format!(
                    "resolver reported '{}' as known but resolve returned None (resolver map / known_names out of sync)",
                    panel.visualization_ref
                ),
                span: panel.visualization_ref_span,
            }])
        })?;
        referenced_visualizations.push(panel.visualization_ref.clone());
        panels.push(CompiledPanel {
            title: panel.title.clone(),
            visualization_ref: panel.visualization_ref.clone(),
            visualization: compiled_viz.clone(),
            authorization: panel
                .requires
                .iter()
                .map(|r| lower_require(r.roles.iter()))
                .collect(),
        });
    }

    let selection_graph: Vec<CompiledSelectionEdge> = dashboard
        .panels
        .iter()
        .flat_map(|p| {
            p.selection_links.iter().map(|link| CompiledSelectionEdge {
                from: p.title.clone(),
                to: link.target.clone(),
            })
        })
        .collect();

    referenced_visualizations.sort();
    referenced_visualizations.dedup();

    Ok(CompiledDashboard {
        name: dashboard.name.clone(),
        version: dashboard.version.clone(),
        dashboard_authorization,
        filters,
        panels,
        selection_graph,
        referenced_visualizations,
    })
}

fn lower_require<'a>(roles: impl IntoIterator<Item = &'a String>) -> CompiledAuthorization {
    let roles: Vec<String> = roles.into_iter().cloned().collect();
    // The predicate string uses the same s-expression shape as
    // D-017's caveat wire. `(in principal.role (role-set "a" "b"))`
    // reads as: the principal's role facet is a member of the given
    // role-set literal.
    let quoted: Vec<String> = roles
        .iter()
        .map(|r| format!("\"{}\"", r.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect();
    let predicate = format!("(in principal.role (role-set {}))", quoted.join(" "));
    CompiledAuthorization {
        kind: "require role in".to_string(),
        roles,
        predicate,
    }
}

fn lower_style(s: &StyleBlock, required_roles: &mut Vec<String>) -> CompiledStyle {
    let axis_roles: Vec<String> = s
        .axes
        .as_ref()
        .map(|a| a.roles.iter().map(|r| r.name.clone()).collect())
        .unwrap_or_default();
    for r in &axis_roles {
        required_roles.push(r.clone());
    }
    CompiledStyle {
        padding: s.padding.as_ref().map(|p| p.value),
        axis_roles,
    }
}

/// Convenience: parse + compile in one call. Common consumer path
/// (CLI, tests, examples).
///
/// # Errors
///
/// Returns [`CompileError::Semantic`] on validation failure, or
/// propagates a `parse` error via a `Semantic` wrapping — the CLI
/// distinguishes them by inspecting the enum.
pub fn compile_source(
    source: &str,
    roles: &ChartPaletteRoles,
) -> Result<CompiledVisualization, CompileSourceError> {
    let viz = crate::parser::parse(source).map_err(CompileSourceError::Parse)?;
    compile(&viz, roles).map_err(CompileSourceError::Compile)
}

/// Top-level error union covering both parser and compile-time
/// failures — the shape a CLI consumer wants.
#[derive(Debug, Clone, PartialEq)]
pub enum CompileSourceError {
    Parse(crate::parser::ParseError),
    Compile(CompileError),
}

impl std::fmt::Display for CompileSourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parse(e) => write!(f, "{e}"),
            Self::Compile(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for CompileSourceError {}

impl CompileSourceError {
    /// Render a human-readable multi-line diagnostic against the
    /// original source. Every underlying error carries its span, so
    /// this loops and rehydrates each into a `line X, column Y`
    /// prefix.
    #[must_use]
    pub fn display(&self, source: &str) -> String {
        match self {
            Self::Parse(e) => e.display(source),
            Self::Compile(CompileError::Semantic(errs)) => errs
                .iter()
                .map(|e| e.display(source))
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    fn seed() -> ChartPaletteRoles {
        ChartPaletteRoles::seed()
    }

    #[test]
    fn compiles_the_headline_example_to_stable_shape() {
        let viz = parse(
            r#"visualization "reqs" {
                source dataset {
                    query: "SELECT bucket, service, latency FROM t"
                    columns: [bucket: temporal, service: string, latency: number]
                }
                marks {
                    bar { x: bucket, y: latency, fill: chart-categorical(service) }
                }
                interactions {
                    hover: highlight-mark
                    click: emit-selection
                }
                style {
                    padding: 24
                    axes { chart-axis-line, chart-grid }
                }
            }"#,
        )
        .expect("parse");
        let cv = compile(&viz, &seed()).expect("compile");
        assert_eq!(cv.name, "reqs");
        assert_eq!(cv.sources.len(), 1);
        assert_eq!(cv.sources[0].columns.len(), 3);
        assert_eq!(cv.marks.len(), 1);
        assert_eq!(cv.marks[0].mark_type, "bar");
        assert_eq!(cv.marks[0].encodings.len(), 3);
        assert_eq!(cv.interactions.len(), 2);
        assert_eq!(cv.style.padding, Some(24.0));
        assert_eq!(cv.style.axis_roles, vec!["chart-axis-line", "chart-grid"]);
        // required_roles is deterministic + deduplicated.
        assert_eq!(
            cv.required_roles,
            vec!["chart-axis-line", "chart-categorical", "chart-grid"]
        );
    }

    #[test]
    fn compiles_role_fn_to_role_encoding_value() {
        let viz = parse(
            r#"visualization "r" {
                source d { query: "s" columns: [x: number, s: string] }
                marks { bar { x: x, fill: chart-categorical(s) } }
            }"#,
        )
        .unwrap();
        let cv = compile(&viz, &seed()).unwrap();
        let enc = &cv.marks[0].encodings[1];
        assert_eq!(enc.channel, "fill");
        match &enc.value {
            CompiledEncodingValue::Role {
                role,
                domain_column,
            } => {
                assert_eq!(role, "chart-categorical");
                assert_eq!(domain_column, "s");
            }
            other => panic!("expected role, got {other:?}"),
        }
    }

    #[test]
    fn compiles_column_reference_to_column_encoding_value() {
        let viz = parse(
            r#"visualization "r" {
                source d { query: "s" columns: [x: number, y: number] }
                marks { line { x: x, y: y } }
            }"#,
        )
        .unwrap();
        let cv = compile(&viz, &seed()).unwrap();
        match &cv.marks[0].encodings[0].value {
            CompiledEncodingValue::Column { column } => assert_eq!(column, "x"),
            other => panic!("expected column, got {other:?}"),
        }
    }

    #[test]
    fn compile_serializes_to_json_deterministically() {
        let viz = parse(
            r#"visualization "j" {
                source d { query: "s" columns: [x: number] }
                marks { point { x: x } }
            }"#,
        )
        .unwrap();
        let cv = compile(&viz, &seed()).unwrap();
        let a = serde_json::to_string(&cv).unwrap();
        let b = serde_json::to_string(&cv).unwrap();
        assert_eq!(a, b);
        // Round-trips through JSON.
        let decoded: CompiledVisualization = serde_json::from_str(&a).unwrap();
        assert_eq!(decoded, cv);
    }

    #[test]
    fn compile_short_circuits_on_validation_error() {
        let viz = parse(
            r#"visualization "e" {
                source d { query: "s" columns: [x: number] }
                marks { bar { fill: chart-nonsense(x) } }
            }"#,
        )
        .unwrap();
        let err = compile(&viz, &seed()).expect_err("should fail");
        match err {
            CompileError::Semantic(errs) => {
                assert!(!errs.is_empty());
            }
        }
    }

    #[test]
    fn compile_source_convenience_parses_and_compiles() {
        let cv = compile_source(
            r#"visualization "c" {
                source d { query: "s" columns: [x: number] }
                marks { point { x: x } }
            }"#,
            &seed(),
        )
        .unwrap();
        assert_eq!(cv.name, "c");
    }

    #[test]
    fn compile_source_display_renders_multi_error() {
        let src = r#"visualization "e" {
            source d { query: "s" columns: [x: number] }
            marks { bar { fill: chart-nonsense(missing) } }
        }"#;
        let err = compile_source(src, &seed()).expect_err("should fail");
        let msg = err.display(src);
        assert!(msg.contains("chart-nonsense"), "{msg}");
        assert!(msg.contains("missing"), "{msg}");
    }

    #[test]
    fn required_roles_is_empty_when_no_roles_referenced() {
        let viz = parse(
            r#"visualization "n" {
                source d { query: "s" columns: [a: number, b: number] }
                marks { scatter { x: a, y: b } }
            }"#,
        )
        .unwrap();
        let cv = compile(&viz, &seed()).unwrap();
        assert!(cv.required_roles.is_empty());
    }

    #[test]
    fn required_roles_dedups_repeated_references() {
        let viz = parse(
            r#"visualization "d" {
                source d { query: "s" columns: [a: number, s: string] }
                marks {
                    bar { x: a, fill: chart-categorical(s) }
                    scatter { x: a, y: a, fill: chart-categorical(s) }
                }
            }"#,
        )
        .unwrap();
        let cv = compile(&viz, &seed()).unwrap();
        assert_eq!(cv.required_roles, vec!["chart-categorical"]);
    }

    // ---------------------------------------------------------------
    // Dashboard-compilation tests.
    // ---------------------------------------------------------------

    use crate::ast::TopLevel;
    use crate::parser::parse_top_level;

    fn simple_viz(name: &str) -> CompiledVisualization {
        // Compile a one-mark visualization the resolver can hand out
        // for panel refs in dashboard tests.
        let src = format!(
            r#"visualization "{name}" {{
                source d {{ query: "SELECT x FROM t" columns: [x: number] }}
                marks {{ point {{ x: x }} }}
            }}"#
        );
        compile_source(&src, &seed()).expect("compile inner")
    }

    fn resolver(names: &[&str]) -> MapDashboardResolver {
        let mut r = MapDashboardResolver::new();
        for n in names {
            r.insert(*n, simple_viz(n));
        }
        r
    }

    fn dashboard(src: &str) -> Dashboard {
        match parse_top_level(src).expect("parse") {
            TopLevel::Dashboard(d) => d,
            TopLevel::Visualization(_) => panic!("expected dashboard"),
        }
    }

    #[test]
    fn compiles_headline_dashboard_to_stable_shape() {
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
        let cd = compile_dashboard(
            &d,
            &resolver(&[
                "revenue-by-region",
                "latency-p99",
                "error-rate",
                "top-errors-table",
            ]),
        )
        .expect("compile");
        assert_eq!(cd.name, "engineering-metrics");
        assert_eq!(cd.version.as_deref(), Some("1.0.0"));
        assert_eq!(cd.dashboard_authorization.len(), 1);
        assert_eq!(
            cd.dashboard_authorization[0].roles,
            vec![
                "engineer".to_string(),
                "manager".to_string(),
                "admin".to_string()
            ]
        );
        assert_eq!(cd.filters.len(), 1);
        assert_eq!(cd.filters[0].name, "time-range");
        assert_eq!(cd.panels.len(), 4);
        assert_eq!(cd.panels[0].title, "Revenue");
        assert_eq!(cd.panels[0].authorization.len(), 1);
        assert_eq!(cd.panels[0].visualization.name, "revenue-by-region");
        assert_eq!(cd.selection_graph.len(), 1);
        assert_eq!(cd.selection_graph[0].from, "Top errors");
        assert_eq!(cd.selection_graph[0].to, "Error rate");
        assert_eq!(cd.referenced_visualizations.len(), 4);
        // Deterministic + sorted.
        assert_eq!(
            cd.referenced_visualizations,
            vec![
                "error-rate".to_string(),
                "latency-p99".to_string(),
                "revenue-by-region".to_string(),
                "top-errors-table".to_string(),
            ]
        );
    }

    #[test]
    fn dashboard_compiles_deterministically_through_json() {
        let d = dashboard(
            r#"dashboard "d" {
                filter f { default: "a", options: ["a", "b"] }
                panel "P" { visualization v }
            }"#,
        );
        let cd = compile_dashboard(&d, &resolver(&["v"])).unwrap();
        let a = serde_json::to_string(&cd).unwrap();
        let b = serde_json::to_string(&cd).unwrap();
        assert_eq!(a, b);
        let decoded: CompiledDashboard = serde_json::from_str(&a).unwrap();
        assert_eq!(decoded, cd);
    }

    #[test]
    fn compile_dashboard_short_circuits_on_undefined_ref() {
        let d = dashboard(
            r#"dashboard "d" {
                panel "P" { visualization missing }
            }"#,
        );
        let err = compile_dashboard(&d, &resolver(&["only-known"])).expect_err("should fail");
        match err {
            CompileError::Semantic(errs) => {
                assert!(errs.iter().any(
                    |e| e.kind == crate::validate::ValidateErrorKind::UndefinedVisualizationRef
                ));
            }
        }
    }

    #[test]
    fn compile_dashboard_authorization_predicate_shape() {
        let d = dashboard(
            r#"dashboard "d" {
                require role in ("admin")
                panel "p" { visualization v }
            }"#,
        );
        let cd = compile_dashboard(&d, &resolver(&["v"])).unwrap();
        let auth = &cd.dashboard_authorization[0];
        assert_eq!(auth.kind, "require role in");
        assert_eq!(auth.roles, vec!["admin".to_string()]);
        assert_eq!(auth.predicate, "(in principal.role (role-set \"admin\"))");
    }

    #[test]
    fn compile_dashboard_flattens_multiple_selection_links() {
        let d = dashboard(
            r#"dashboard "d" {
                panel "A" { visualization v }
                panel "B" { visualization v }
                panel "C" {
                    visualization v
                    link selection to "A"
                    link selection to "B"
                }
            }"#,
        );
        let cd = compile_dashboard(&d, &resolver(&["v"])).unwrap();
        assert_eq!(cd.selection_graph.len(), 2);
        assert!(cd
            .selection_graph
            .iter()
            .any(|e| e.from == "C" && e.to == "A"));
        assert!(cd
            .selection_graph
            .iter()
            .any(|e| e.from == "C" && e.to == "B"));
    }

    #[test]
    fn compile_dashboard_dedups_referenced_visualizations() {
        // Two panels sharing a single visualization ref should
        // deduplicate in referenced_visualizations.
        let d = dashboard(
            r#"dashboard "d" {
                panel "A" { visualization v }
                panel "B" { visualization v }
            }"#,
        );
        let cd = compile_dashboard(&d, &resolver(&["v"])).unwrap();
        assert_eq!(cd.referenced_visualizations, vec!["v".to_string()]);
    }

    #[test]
    fn compile_dashboard_import_alias_resolves_via_resolver() {
        // The dashboard imports `latency` from a path; the resolver
        // has the alias registered.
        let d = dashboard(
            r#"dashboard "d" {
                import "panels/latency.viz" as latency
                panel "L" { visualization latency }
            }"#,
        );
        // Resolver has `latency` in its known_names + resolve map.
        let cd = compile_dashboard(&d, &resolver(&["latency"])).unwrap();
        assert_eq!(cd.panels[0].visualization.name, "latency");
    }

    #[test]
    fn compile_dashboard_import_alias_resolver_out_of_sync_errors() {
        // The alias is in validate's effective_refs (via import) but
        // NOT in the resolver's actual map — the defensive branch in
        // compile_dashboard reports UndefinedVisualizationRef.
        let d = dashboard(
            r#"dashboard "d" {
                import "panels/latency.viz" as latency
                panel "L" { visualization latency }
            }"#,
        );
        let empty = MapDashboardResolver::new();
        let err = compile_dashboard(&d, &empty).expect_err("should fail");
        match err {
            CompileError::Semantic(errs) => {
                assert!(errs.iter().any(
                    |e| e.kind == crate::validate::ValidateErrorKind::UndefinedVisualizationRef
                ));
            }
        }
    }

    #[test]
    fn compile_dashboard_preserves_panel_ordering() {
        let d = dashboard(
            r#"dashboard "d" {
                panel "C" { visualization v }
                panel "A" { visualization v }
                panel "B" { visualization v }
            }"#,
        );
        let cd = compile_dashboard(&d, &resolver(&["v"])).unwrap();
        let titles: Vec<&str> = cd.panels.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(titles, vec!["C", "A", "B"]);
    }

    #[test]
    fn compile_dashboard_with_no_version_emits_null() {
        let d = dashboard(
            r#"dashboard "d" {
                panel "p" { visualization v }
            }"#,
        );
        let cd = compile_dashboard(&d, &resolver(&["v"])).unwrap();
        assert!(cd.version.is_none());
        let json = serde_json::to_string(&cd).unwrap();
        assert!(json.contains("\"version\":null"));
    }

    #[test]
    fn compile_dashboard_authorization_predicate_escapes_quotes() {
        // A role name containing a `"` should be JSON-safe in the
        // predicate string.
        let src = r#"dashboard "d" {
            require role in ("weird\"role")
            panel "p" { visualization v }
        }"#;
        let d = dashboard(src);
        let cd = compile_dashboard(&d, &resolver(&["v"])).unwrap();
        let pred = &cd.dashboard_authorization[0].predicate;
        assert!(
            pred.contains(r#"\""#),
            "predicate should escape quotes: {pred}"
        );
    }

    #[test]
    fn compile_dashboard_multiple_dashboard_require_clauses_are_and() {
        // Multiple dashboard-scope requires compile to a list of
        // independent authorization records — the runtime evaluator
        // ANDs them semantically.
        let d = dashboard(
            r#"dashboard "d" {
                require role in ("admin")
                require role in ("workspace-owner")
                panel "p" { visualization v }
            }"#,
        );
        let cd = compile_dashboard(&d, &resolver(&["v"])).unwrap();
        assert_eq!(cd.dashboard_authorization.len(), 2);
        assert_eq!(
            cd.dashboard_authorization[0].roles,
            vec!["admin".to_string()]
        );
        assert_eq!(
            cd.dashboard_authorization[1].roles,
            vec!["workspace-owner".to_string()]
        );
    }
}
