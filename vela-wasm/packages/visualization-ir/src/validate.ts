// Validator — pure-JS mirror of
// `crates/wasmos-viz-ir/src/validate.rs`. Same rules, same error
// discrimination. Consumers running the Rust CLI get identical
// semantic diagnostics.

import type {
  AstBinding,
  AstDashboard,
  AstMark,
  AstVisualization,
  Span,
} from "./parser.js";
import type { IrMarkType } from "./types.js";

export type ValidateErrorKind =
  | "undefined-column"
  | "unknown-role"
  | "unknown-channel"
  | "unknown-mark-type"
  | "cyclic-source"
  | "duplicate-column"
  | "duplicate-source"
  | "no-marks"
  | "no-source"
  // Dashboard-scope kinds.
  | "undefined-visualization-ref"
  | "undefined-selection-target"
  | "duplicate-panel-title"
  | "empty-filter-options"
  | "filter-default-not-in-options"
  | "no-panels";

export class VizIrValidateError extends Error {
  readonly kind: ValidateErrorKind;
  readonly span: Span;
  constructor(kind: ValidateErrorKind, message: string, span: Span) {
    super(message);
    this.name = "VizIrValidateError";
    this.kind = kind;
    this.span = span;
  }

  display(source: string): string {
    const { line, column } = spanToLineCol(source, this.span.start);
    return `validate error at line ${line}, column ${column}: ${this.message}`;
  }
}

function spanToLineCol(
  source: string,
  offset: number,
): { line: number; column: number } {
  let line = 1;
  let column = 1;
  const end = Math.min(offset, source.length);
  for (let i = 0; i < end; i++) {
    if (source.charAt(i) === "\n") {
      line++;
      column = 1;
    } else {
      column++;
    }
  }
  return { line, column };
}

/** The set of role names accepted by the compiler. The seed matches
 * the five chart-palette entries in `docs/styling-ir/roles.md`
 * (hyphenated surface spellings). */
export class ChartPaletteRoles {
  private readonly roles: Set<string>;

  constructor(roles: Iterable<string> = []) {
    this.roles = new Set<string>(roles);
  }

  static seed(): ChartPaletteRoles {
    return new ChartPaletteRoles([
      "chart-categorical",
      "chart-sequential",
      "chart-diverging",
      "chart-axis-line",
      "chart-grid",
    ]);
  }

  contains(role: string): boolean {
    return this.roles.has(role);
  }

  add(role: string): void {
    this.roles.add(role);
  }
}

/** Validate the AST. Returns an ordered list of errors — the caller
 * sees every failure at once, matching the Rust compiler's shape. */
export function validate(
  viz: AstVisualization,
  roles: ChartPaletteRoles,
): VizIrValidateError[] {
  const errors: VizIrValidateError[] = [];

  if (viz.sources.length === 0) {
    errors.push(
      new VizIrValidateError(
        "no-source",
        "visualization has no source block",
        viz.span,
      ),
    );
  }
  if (!viz.marks || viz.marks.length === 0) {
    errors.push(
      new VizIrValidateError(
        "no-marks",
        "visualization has no marks",
        viz.span,
      ),
    );
  }

  const seenSources = new Set<string>();
  const allColumns = new Set<string>();
  for (const src of viz.sources) {
    if (seenSources.has(src.name)) {
      errors.push(
        new VizIrValidateError(
          "duplicate-source",
          `duplicate source name '${src.name}'`,
          src.span,
        ),
      );
    } else {
      seenSources.add(src.name);
    }
    const cols = new Set<string>();
    for (const col of src.columns) {
      if (cols.has(col.name)) {
        errors.push(
          new VizIrValidateError(
            "duplicate-column",
            `duplicate column '${col.name}' in source '${src.name}'`,
            col.span,
          ),
        );
      } else {
        cols.add(col.name);
      }
      allColumns.add(col.name);
    }
  }

  if (viz.marks) {
    for (const mark of viz.marks) {
      const allowed = channelsForMark(mark.markType);
      for (const b of mark.bindings) {
        if (!allowed.includes(b.channel)) {
          errors.push(
            new VizIrValidateError(
              "unknown-channel",
              `channel '${b.channel}' is not valid for mark '${mark.markType}'; allowed: ${allowed.join(", ")}`,
              b.span,
            ),
          );
        }
        checkBindingValue(b, allColumns, roles, errors);
      }
    }
  }

  if (viz.style && viz.style.axisRoles.length > 0) {
    for (const roleName of viz.style.axisRoles) {
      if (!roles.contains(roleName)) {
        errors.push(
          new VizIrValidateError(
            "unknown-role",
            `unknown chart-palette role '${roleName}'; not in the catalog`,
            viz.style.span,
          ),
        );
      }
    }
  }

  if (viz.interactions) {
    for (const i of viz.interactions) {
      if (i.event === "brush" && i.action !== "emit-selection") {
        errors.push(
          new VizIrValidateError(
            "unknown-channel",
            `brush interaction must use 'emit-selection' (got '${i.action}')`,
            i.span,
          ),
        );
      }
    }
  }

  return errors;
}

function checkBindingValue(
  b: AstBinding,
  allColumns: Set<string>,
  roles: ChartPaletteRoles,
  errors: VizIrValidateError[],
): void {
  const v = b.value;
  if (v.kind === "column") {
    if (!allColumns.has(v.name)) {
      errors.push(
        new VizIrValidateError(
          "undefined-column",
          `mark references undefined column '${v.name}'`,
          v.span,
        ),
      );
    }
    return;
  }
  // role fn
  if (!roles.contains(v.name)) {
    errors.push(
      new VizIrValidateError(
        "unknown-role",
        `unknown chart-palette role '${v.name}'; not in the catalog`,
        v.span,
      ),
    );
  }
  if (!allColumns.has(v.argColumn)) {
    errors.push(
      new VizIrValidateError(
        "undefined-column",
        `role function references undefined column '${v.argColumn}'`,
        v.span,
      ),
    );
  }
}

/** Validate a dashboard AST against a set of known visualization-ref
 * names. Returns every failure in one pass — matches the Rust shape.
 *
 * The dashboard's own `import "..." as name` clauses are folded into
 * the effective known-names set before reference-resolution. */
export function validateDashboard(
  d: AstDashboard,
  knownVizRefs: Set<string>,
): VizIrValidateError[] {
  const errors: VizIrValidateError[] = [];

  if (d.panels.length === 0) {
    errors.push(
      new VizIrValidateError("no-panels", "dashboard has no panels", d.span),
    );
  }

  const effectiveRefs = new Set<string>(knownVizRefs);
  for (const imp of d.imports) {
    effectiveRefs.add(imp.alias);
  }

  for (const f of d.filters) {
    if (f.options.length === 0) {
      errors.push(
        new VizIrValidateError(
          "empty-filter-options",
          `filter '${f.name}' has no options`,
          f.span,
        ),
      );
    } else if (!f.options.includes(f.default)) {
      errors.push(
        new VizIrValidateError(
          "filter-default-not-in-options",
          `filter '${f.name}' default '${f.default}' is not in options list`,
          f.span,
        ),
      );
    }
  }

  const seenTitles = new Set<string>();
  for (const p of d.panels) {
    if (seenTitles.has(p.title)) {
      errors.push(
        new VizIrValidateError(
          "duplicate-panel-title",
          `duplicate panel title '${p.title}'`,
          p.titleSpan,
        ),
      );
    } else {
      seenTitles.add(p.title);
    }
  }

  for (const p of d.panels) {
    if (!effectiveRefs.has(p.visualizationRef)) {
      errors.push(
        new VizIrValidateError(
          "undefined-visualization-ref",
          `panel '${p.title}' references undefined visualization '${p.visualizationRef}' (add an \`import "..." as ${p.visualizationRef}\` clause or register the name with the compiler resolver)`,
          p.visualizationRefSpan,
        ),
      );
    }
    for (const link of p.selectionLinks) {
      if (!seenTitles.has(link.target)) {
        errors.push(
          new VizIrValidateError(
            "undefined-selection-target",
            `selection-link target '${link.target}' does not match any panel title in dashboard '${d.name}'`,
            link.targetSpan,
          ),
        );
      }
      if (link.target === p.title) {
        errors.push(
          new VizIrValidateError(
            "undefined-selection-target",
            `selection-link target '${link.target}' is the same panel — self-links are not permitted`,
            link.targetSpan,
          ),
        );
      }
    }
  }

  return errors;
}

function channelsForMark(mark: IrMarkType): string[] {
  switch (mark) {
    case "bar":
    case "area":
      return ["x", "y", "fill", "stroke"];
    case "line":
      return ["x", "y", "stroke", "size"];
    case "scatter":
    case "point":
      return ["x", "y", "fill", "stroke", "size", "shape"];
    case "arc":
      return ["angle", "radius", "fill", "stroke"];
  }
}

// Marker for the AstMark import so tsc doesn't strip the type reference.
// (Type-only imports are erased; naming the type keeps it in the module graph.)
type _MarkBrand = AstMark;
