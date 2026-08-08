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

use crate::ast::{
    ColumnType, InteractionAction, InteractionDecl, InteractionEvent, MarkBinding, MarkDecl,
    MarkType, MarkValue, SourceBlock, StyleBlock, Visualization,
};
use crate::validate::{validate, ChartPaletteRoles, ValidateError};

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
    Role {
        role: String,
        domain_column: String,
    },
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
pub fn compile(
    viz: &Visualization,
    roles: &ChartPaletteRoles,
) -> CompileResult {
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
}
