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
