// AST types for the visualization IR.
//
// The parser produces this tree; the compiler consumes it against a
// role catalog (via `docs/styling-ir/roles.md`'s chart-palette
// entries per D-011's role-catalog process) and lowers each mark
// into a backend-neutral `CompiledMark` the D3 renderer (or any
// peer backend) can consume.
//
// Every node carries a `Span` — byte-offset half-open range into the
// source — so parse and compile diagnostics can point an editor at
// the exact character range. Mirrors the shape of
// `wasmos-styling-ir::ast::Span` on purpose: reviewers reading both
// IRs side-by-side see the same wire.

/// Half-open byte-offset span into the parsed source: `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    #[must_use]
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }
}

/// The root AST node — one `visualization "name" { ... }` block per
/// source file (the grammar accepts exactly one, per D-018 Phase-3
/// scoping).
#[derive(Debug, Clone, PartialEq)]
pub struct Visualization {
    pub span: Span,
    /// The name — the string literal after the `visualization`
    /// keyword. Uniquely identifies the viz in tooling / logs; no
    /// runtime semantic beyond that.
    pub name: String,
    pub name_span: Span,
    /// One or more `source <name> { ... }` blocks. Phase-3 accepts a
    /// single primary source; the grammar is a list for forward
    /// compatibility with the Phase-4 cross-source federation shape.
    pub sources: Vec<SourceBlock>,
    /// The marks block — describes the data-to-visual mappings.
    pub marks: Option<MarksBlock>,
    /// The interactions block — describes hover / click / brush
    /// behaviour in intent terms (no D3 idiom names).
    pub interactions: Option<InteractionsBlock>,
    /// The style block — non-color scaffolding (padding, axes).
    /// Colours live in the marks block via the `chart-*` role
    /// functions, per the "chart-palette roles are the ONLY way to
    /// specify colours" design constraint.
    pub style: Option<StyleBlock>,
}

/// A `source <name> { query: "..." columns: [...] }` block — the
/// declarative dataset descriptor. Compiles to a
/// `wasmos:dataset/query-spec`-shape payload (Phase-2 shape) that the
/// consumer's dataset provider evaluates.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceBlock {
    pub span: Span,
    pub name: String,
    pub name_span: Span,
    /// The SQL query verbatim — the parser does not analyse the SQL,
    /// per the D-018 Phase-2 non-goal ("LSP for the SQL grammar").
    pub query: String,
    pub query_span: Span,
    /// Declared column shape: `columns: [x: number, y: number,
    /// category: string]`. Column entries are validated at parse
    /// time (name + one of the known `ColumnType` variants);
    /// cross-checks against mark encodings run in the compiler.
    pub columns: Vec<ColumnSpec>,
}

/// One column entry inside a `columns: [...]` list.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnSpec {
    pub span: Span,
    pub name: String,
    pub name_span: Span,
    pub column_type: ColumnType,
    pub type_span: Span,
}

/// Closed vocabulary of column types the Phase-3 grammar accepts.
/// Every type maps 1:1 onto `wasmos:viz/visualization#column-type`;
/// adding a variant requires extending both this enum AND the WIT
/// interface (paired change, per D-018 §Consequences).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColumnType {
    String,
    Number,
    Boolean,
    Temporal,
}

impl ColumnType {
    #[must_use]
    pub fn from_str(s: &str) -> Option<Self> {
        Some(match s {
            "string" => Self::String,
            "number" => Self::Number,
            "boolean" => Self::Boolean,
            "temporal" => Self::Temporal,
            _ => return None,
        })
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Temporal => "temporal",
        }
    }
}

/// A `marks { ... }` block — one or more mark declarations.
#[derive(Debug, Clone, PartialEq)]
pub struct MarksBlock {
    pub span: Span,
    pub marks: Vec<MarkDecl>,
}

/// One mark: `bar { x: <col>, y: <col>, fill: <color-expr> }`.
///
/// The `bindings` map keys are encoding channels the compiler
/// validates against the mark's declared channel set (`x`, `y`,
/// `fill`, `stroke`, `size`, `shape`, ...).
#[derive(Debug, Clone, PartialEq)]
pub struct MarkDecl {
    pub span: Span,
    pub mark_type: MarkType,
    pub mark_type_span: Span,
    pub bindings: Vec<MarkBinding>,
}

/// Closed vocabulary of Phase-3 mark types. See
/// `docs/viz-ir/marks.md` for the per-mark channel + encoding
/// contract. Adding a mark type is a docs-first process (the marks
/// catalog is a living doc, mirroring D-011's role catalog).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MarkType {
    Bar,
    Line,
    Scatter,
    Area,
    Point,
    Arc,
}

impl MarkType {
    #[must_use]
    pub fn from_str(s: &str) -> Option<Self> {
        Some(match s {
            "bar" => Self::Bar,
            "line" => Self::Line,
            "scatter" => Self::Scatter,
            "area" => Self::Area,
            "point" => Self::Point,
            "arc" => Self::Arc,
            _ => return None,
        })
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bar => "bar",
            Self::Line => "line",
            Self::Scatter => "scatter",
            Self::Area => "area",
            Self::Point => "point",
            Self::Arc => "arc",
        }
    }
}

/// One `<channel>: <value>` inside a mark declaration.
#[derive(Debug, Clone, PartialEq)]
pub struct MarkBinding {
    pub span: Span,
    /// Encoding channel (`x`, `y`, `fill`, `stroke`, `size`,
    /// `shape`, `angle`, `radius`). Compiler validates against the
    /// mark type's declared channels.
    pub channel: String,
    pub channel_span: Span,
    pub value: MarkValue,
}

/// A mark-channel value — either a column reference (`x: y-column`)
/// or a role-function call (`fill: chart-categorical(category)`).
///
/// Literal hex codes are DELIBERATELY absent: the design constraint
/// "chart-palette roles are the ONLY way to specify colours"
/// forecloses `fill: "#ff0000"` at the grammar layer.
#[derive(Debug, Clone, PartialEq)]
pub enum MarkValue {
    /// Reference to a column declared in a source block.
    Column { span: Span, name: String },
    /// A role-function call: `chart-categorical(category)`,
    /// `chart-sequential(temperature)`, `chart-diverging(delta)`. The
    /// function name maps 1:1 onto a role in the chart-palette
    /// category of `docs/styling-ir/roles.md`; the argument is the
    /// column that supplies the scale's domain.
    RoleFn {
        span: Span,
        name: String,
        name_span: Span,
        arg_column: String,
        arg_span: Span,
    },
}

/// An `interactions { ... }` block.
#[derive(Debug, Clone, PartialEq)]
pub struct InteractionsBlock {
    pub span: Span,
    pub interactions: Vec<InteractionDecl>,
}

/// One interaction declaration: `hover: highlight-mark`,
/// `click: emit-selection`, `brush: emit-selection`.
#[derive(Debug, Clone, PartialEq)]
pub struct InteractionDecl {
    pub span: Span,
    pub event: InteractionEvent,
    pub event_span: Span,
    pub action: InteractionAction,
    pub action_span: Span,
}

/// The interaction event the renderer surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InteractionEvent {
    Hover,
    Click,
    Brush,
}

impl InteractionEvent {
    #[must_use]
    pub fn from_str(s: &str) -> Option<Self> {
        Some(match s {
            "hover" => Self::Hover,
            "click" => Self::Click,
            "brush" => Self::Brush,
            _ => return None,
        })
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hover => "hover",
            Self::Click => "click",
            Self::Brush => "brush",
        }
    }
}

/// The action a fired interaction takes. The action vocabulary is
/// intent-shaped (`emit-selection`, `highlight-mark`) not
/// implementation-shaped (no `dispatch-custom-event`, no
/// `d3-brush`). The renderer picks the concrete implementation.
///
/// `emit-selection` produces a first-class relational selection
/// payload (D-018 property 3) — the payload's rows are the ones the
/// interaction targeted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InteractionAction {
    /// Highlight the targeted mark(s) without writing to the
    /// selection relation. Cosmetic; a hover state, not persistent.
    HighlightMark,
    /// Write the targeted mark(s) to the selection relation. This is
    /// the D-018 property 3 path — hosts subscribing to the runtime
    /// see the write and can propagate it to linked views.
    EmitSelection,
}

impl InteractionAction {
    #[must_use]
    pub fn from_str(s: &str) -> Option<Self> {
        Some(match s {
            "highlight-mark" => Self::HighlightMark,
            "emit-selection" => Self::EmitSelection,
            _ => return None,
        })
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HighlightMark => "highlight-mark",
            Self::EmitSelection => "emit-selection",
        }
    }
}

/// A `style { ... }` block — scaffolding-only, no colours (colours
/// travel with the marks). The block accepts `padding`, `axes` and
/// (for forward compatibility) an `extension` list mirroring the
/// styling IR's per-backend escape hatch.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleBlock {
    pub span: Span,
    /// Numeric padding in CSS pixels applied uniformly around the
    /// plot. `None` = renderer default (typically 16 px).
    pub padding: Option<StylePadding>,
    /// The axes descriptor: which role each axis resolves against
    /// (`chart-axis-line`, `chart-grid`). Optional — a renderer
    /// without a bound theme falls back to `currentColor`.
    pub axes: Option<StyleAxes>,
}

/// A `padding: <number>` declaration.
#[derive(Debug, Clone, PartialEq)]
pub struct StylePadding {
    pub span: Span,
    pub value: f64,
    pub value_span: Span,
}

/// The `axes { <role>, <role> }` declaration.
///
/// Each entry is a role name from the chart-palette family
/// (`chart-axis-line`, `chart-grid`); the compiler validates the
/// names against a caller-supplied catalog.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleAxes {
    pub span: Span,
    pub roles: Vec<StyleAxisRole>,
}

/// A single role name inside an `axes { ... }` block.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleAxisRole {
    pub span: Span,
    pub name: String,
}

// ---------------------------------------------------------------------
// Dashboard container — Phase-3 analytics-dashboard rewrite enabler.
//
// A `.viz` file may declare EITHER a `visualization "..." { ... }`
// block (the shipped 2026-08-08 shape) OR a `dashboard "..." { ... }`
// block that composes multiple visualizations with shared filters +
// selection linking. The two productions coexist at the grammar
// layer via the [`TopLevel`] enum; consumers that only expect the
// visualization shape continue to use `parse` (which errors on a
// dashboard file), while dashboard-aware consumers use
// `parse_top_level`.
//
// The dashboard IR is renderer-agnostic in the same sense the
// visualization IR is: it composes visualization refs + filter cells
// + selection linking; every referenced piece compiles through the
// same renderer-agnostic surface. It does NOT know about DBSP,
// DuckDB, or any specific renderer.
// ---------------------------------------------------------------------

/// The top-level parse product. A `.viz` file contains exactly one
/// top-level construct — either a `visualization` block (the shipped
/// shape) or a `dashboard` block (this landing).
#[derive(Debug, Clone, PartialEq)]
pub enum TopLevel {
    Visualization(Visualization),
    Dashboard(Dashboard),
}

/// A `dashboard "name" version "x.y.z" { ... }` block — composes
/// multiple visualizations with shared filters + selection linking.
/// Compiles to a `CompiledDashboard` manifest a runtime consumes.
#[derive(Debug, Clone, PartialEq)]
pub struct Dashboard {
    pub span: Span,
    /// Dashboard identifier — the string literal after the
    /// `dashboard` keyword.
    pub name: String,
    pub name_span: Span,
    /// Optional `version "x.y.z"` header. Metadata only in this
    /// landing (mirrors the D-017 Phase-2 `policy "..." version
    /// "..."` shape); no semver-range enforcement yet.
    pub version: Option<String>,
    pub version_span: Option<Span>,
    /// Optional dashboard-scope `require role in (...)` clauses.
    /// Gates the entire dashboard mount — a viewer whose role is
    /// not in the list should never see the dashboard shell.
    /// Multiple clauses AND. Compiles to policy-shape authorization
    /// records (per D-017's authorization-record shape).
    pub requires: Vec<RequireRole>,
    /// Optional `import "path/to/panel.viz" as name` clauses.
    /// The compiler uses these plus a caller-supplied resolver to
    /// look up the compiled visualization for each panel's
    /// `visualization <name>` reference. Import order is preserved
    /// so a validator can point at the offending source span.
    pub imports: Vec<DashboardImport>,
    /// Filter cell declarations — shared across panels.
    pub filters: Vec<Filter>,
    /// The panels — each references a visualization by identifier
    /// and optionally links its selection to sibling panels.
    pub panels: Vec<Panel>,
}

/// A `require role in ("engineer", "manager", ...)` clause.
///
/// The role-list values are string literals; the compiler lowers
/// each clause to a policy-shape authorization record per D-017
/// (`principal.role in [...]` reads as an `AuthorizationRequest`
/// against the principal facet).
#[derive(Debug, Clone, PartialEq)]
pub struct RequireRole {
    pub span: Span,
    /// One or more role names (string literals inside the `(...)`).
    pub roles: Vec<String>,
}

/// A `import "path/to/panel.viz" as name` clause at the dashboard
/// scope. Purely declarative — the compiler consults a caller-supplied
/// resolver to satisfy each import; the parser does not open the
/// filesystem.
#[derive(Debug, Clone, PartialEq)]
pub struct DashboardImport {
    pub span: Span,
    /// The import path — verbatim from the source. Interpreted by
    /// the caller (typically relative to the dashboard's own file).
    pub path: String,
    pub path_span: Span,
    /// The identifier the imported visualization is bound under —
    /// panels reference this name in their `visualization <alias>`
    /// clause.
    pub alias: String,
    pub alias_span: Span,
}

/// A `filter <name> { default: "...", options: ["...", "..."] }`
/// block. Declares a shared filter cell the runtime binds panels to.
#[derive(Debug, Clone, PartialEq)]
pub struct Filter {
    pub span: Span,
    /// Filter identifier — `time-range`, `region`, `severity`, etc.
    pub name: String,
    pub name_span: Span,
    /// The default option — MUST appear in [`Self::options`].
    pub default: String,
    pub default_span: Span,
    /// The allowed options (string literals). Empty → validate error.
    pub options: Vec<String>,
    pub options_span: Span,
}

/// A `panel "Title" { ... }` block — one visualization slot in the
/// dashboard grid, with optional role gates + selection-linking edges.
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub span: Span,
    /// The panel title (string literal after `panel`). Also acts as
    /// the panel's identity for `link selection to "..."` lookups.
    /// Duplicate titles in one dashboard → validate error.
    pub title: String,
    pub title_span: Span,
    /// Optional panel-scope `require role in (...)` clauses.
    /// A panel's role gate is INDEPENDENT of the dashboard's gate —
    /// a viewer might see the shell but not this panel.
    pub requires: Vec<RequireRole>,
    /// The `visualization <identifier>` clause — the identifier
    /// resolves against the dashboard's import aliases OR against a
    /// caller-supplied resolver's known-names set.
    pub visualization_ref: String,
    pub visualization_ref_span: Span,
    /// Zero or more `link selection to "<target-panel-title>"`
    /// clauses. Each target must resolve to another panel in the
    /// same dashboard (validate-time).
    pub selection_links: Vec<SelectionLink>,
}

/// One `link selection to "Target Panel"` clause inside a panel.
/// Compiles to a directed edge in the manifest's selection graph.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectionLink {
    pub span: Span,
    pub target: String,
    pub target_span: Span,
}
