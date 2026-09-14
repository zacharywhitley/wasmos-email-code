// Types for the visualization IR — mirrors
// crates/wasmos-viz-ir/src/{ast,compile}.rs byte-for-byte on the
// JSON emit shape so a Rust-compiled bundle (via `vela-viz-ir` CLI
// or a future wasm-component invocation) round-trips through the
// same JS surface.

/** Column type — matches `wasmos:viz/visualization#column-type`. */
export type IrColumnType = "string" | "number" | "boolean" | "temporal";

/** Mark type — matches `crates/wasmos-viz-ir/src/ast.rs`
 * `MarkType`. Extending this list requires a Rust-side change too. */
export type IrMarkType = "bar" | "line" | "scatter" | "area" | "point" | "arc";

/** Interaction event surface. */
export type IrInteractionEvent = "hover" | "click" | "brush";

/** Interaction action surface — intent-shaped. */
export type IrInteractionAction = "highlight-mark" | "emit-selection";

/** Encoding value: either a column ref or a role-fn ref. */
export type CompiledEncodingValue =
  | { kind: "column"; column: string }
  | { kind: "role"; role: string; domainColumn: string };

export interface CompiledEncoding {
  channel: string;
  value: CompiledEncodingValue;
}

export interface CompiledColumn {
  name: string;
  columnType: IrColumnType;
}

export interface CompiledSource {
  name: string;
  query: string;
  columns: CompiledColumn[];
}

export interface CompiledMark {
  /** `type` on the wire; renamed from Rust `mark_type` per
   * serde `rename = "type"`. */
  type: IrMarkType;
  encodings: CompiledEncoding[];
}

export interface CompiledInteraction {
  event: IrInteractionEvent;
  action: IrInteractionAction;
}

export interface CompiledStyle {
  padding: number | null;
  axisRoles: string[];
}

/** The top-level compiled visualization — the shape a `<vela-chart>`
 * consumer passes to `chart.setVisualization(compiled)`. */
export interface CompiledVisualization {
  name: string;
  sources: CompiledSource[];
  marks: CompiledMark[];
  interactions: CompiledInteraction[];
  style: CompiledStyle;
  /** Deterministic, deduped, sorted. A theme-binding layer reads
   * this to precompute palette entries without walking every mark. */
  requiredRoles: string[];
}

// ---------------------------------------------------------------------
// Dashboard container — Phase-3 analytics-dashboard rewrite enabler.
// Mirrors `crates/wasmos-viz-ir/src/compile.rs`'s CompiledDashboard.
// A `.dashboard.compiled.json` file is a serialised `CompiledDashboard`.
// ---------------------------------------------------------------------

/** A compiled `require role in (...)` clause — mirrors the D-017
 * policy DSL's authorization-record shape. Runtime evaluators consume
 * this against an `AuthorizationRequest`'s principal facet. */
export interface CompiledAuthorization {
  /** Originating DSL clause tag — currently `"require role in"`. */
  kind: string;
  /** The role-set. Preserved in source order. */
  roles: string[];
  /** Stable prefix-form s-expression — the same wire shape D-017
   * caveats use. Downstream verifiers re-evaluate this string
   * without needing the compiler in scope. */
  predicate: string;
}

/** One shared filter cell — the runtime binds panels to this by name. */
export interface CompiledFilter {
  name: string;
  default: string;
  options: string[];
}

/** One panel entry. Carries the compiled visualization inline (no
 * separate loader step) plus panel-scope authorization gates. */
export interface CompiledPanel {
  title: string;
  visualizationRef: string;
  visualization: CompiledVisualization;
  authorization: CompiledAuthorization[];
}

/** A directed edge in the selection graph, from source panel title to
 * target panel title. */
export interface CompiledSelectionEdge {
  from: string;
  to: string;
}

/** The compiled dashboard manifest — the shape a `.dashboard.compiled.json`
 * file carries. The `@vela/dashboard` runtime (landing sequence row 4)
 * consumes this at mount time. */
export interface CompiledDashboard {
  name: string;
  version: string | null;
  dashboardAuthorization: CompiledAuthorization[];
  filters: CompiledFilter[];
  panels: CompiledPanel[];
  selectionGraph: CompiledSelectionEdge[];
  /** Deterministic, deduped, sorted. Every visualization-ref name
   * any panel referenced. */
  referencedVisualizations: string[];
}
