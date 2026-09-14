// Compiler — lowers the parsed AST into `CompiledVisualization`.
// Byte-identical JSON emit to the Rust compiler for the same source.

import type {
  AstBinding,
  AstDashboard,
  AstInteraction,
  AstMark,
  AstRequireRole,
  AstSource,
  AstStyle,
  AstVisualization,
} from "./parser.js";
import { parse, parseTopLevel } from "./parser.js";
import type {
  CompiledAuthorization,
  CompiledDashboard,
  CompiledEncoding,
  CompiledFilter,
  CompiledInteraction,
  CompiledMark,
  CompiledPanel,
  CompiledSelectionEdge,
  CompiledSource,
  CompiledStyle,
  CompiledVisualization,
} from "./types.js";
import {
  validate,
  validateDashboard,
  VizIrValidateError,
  ChartPaletteRoles,
} from "./validate.js";

/** A compile error — a bundle of the underlying validation errors. */
export class VizIrCompileError extends Error {
  readonly errors: VizIrValidateError[];
  constructor(errors: VizIrValidateError[]) {
    super(`compile failed: ${errors.length} semantic error(s)`);
    this.name = "VizIrCompileError";
    this.errors = errors;
  }

  display(source: string): string {
    return this.errors.map((e) => e.display(source)).join("\n");
  }
}

/** Compile a parsed AST against a role catalog. Returns the
 * backend-neutral shape; throws on any semantic failure. */
export function compile(
  viz: AstVisualization,
  roles: ChartPaletteRoles = ChartPaletteRoles.seed(),
): CompiledVisualization {
  const errors = validate(viz, roles);
  if (errors.length > 0) throw new VizIrCompileError(errors);

  const sources = viz.sources.map(lowerSource);
  const requiredRoles: string[] = [];
  const marks = viz.marks
    ? viz.marks.map((m) => lowerMark(m, requiredRoles))
    : [];
  const interactions = viz.interactions
    ? viz.interactions.map(lowerInteraction)
    : [];
  const style = viz.style
    ? lowerStyle(viz.style, requiredRoles)
    : { padding: null, axisRoles: [] };

  // Deterministic + deduplicated + sorted (matches Rust).
  const dedup = Array.from(new Set(requiredRoles)).sort();

  return {
    name: viz.name,
    sources,
    marks,
    interactions,
    style,
    requiredRoles: dedup,
  };
}

function lowerSource(s: AstSource): CompiledSource {
  return {
    name: s.name,
    query: s.query,
    columns: s.columns.map((c) => ({ name: c.name, columnType: c.columnType })),
  };
}

function lowerMark(m: AstMark, requiredRoles: string[]): CompiledMark {
  const encodings = m.bindings.map((b) => lowerBinding(b, requiredRoles));
  return { type: m.markType, encodings };
}

function lowerBinding(
  b: AstBinding,
  requiredRoles: string[],
): CompiledEncoding {
  const v = b.value;
  if (v.kind === "column") {
    return { channel: b.channel, value: { kind: "column", column: v.name } };
  }
  requiredRoles.push(v.name);
  return {
    channel: b.channel,
    value: { kind: "role", role: v.name, domainColumn: v.argColumn },
  };
}

function lowerInteraction(i: AstInteraction): CompiledInteraction {
  return { event: i.event, action: i.action };
}

function lowerStyle(s: AstStyle, requiredRoles: string[]): CompiledStyle {
  for (const r of s.axisRoles) requiredRoles.push(r);
  return { padding: s.padding, axisRoles: s.axisRoles };
}

/** Convenience: parse + compile. */
export function compileSource(
  source: string,
  roles: ChartPaletteRoles = ChartPaletteRoles.seed(),
): CompiledVisualization {
  return compile(parse(source), roles);
}

// ---------------------------------------------------------------------
// Dashboard compilation — Phase-3 analytics-dashboard rewrite enabler.
// Mirrors `crates/wasmos-viz-ir/src/compile.rs`'s dashboard path.
// ---------------------------------------------------------------------

/** Resolver interface — the caller supplies a map from
 * visualization-ref names (as written in `visualization <name>` panel
 * clauses) to compiled visualization shapes. The compiler does NOT
 * open the filesystem; the caller (typically the CLI) is responsible
 * for compiling sibling `.viz` files and passing them here.
 *
 * The dashboard's own `import "..." as name` clauses are implicitly
 * folded into the effective known-names set at validate time; a
 * production caller registers each imported panel's compiled shape
 * under its alias.
 */
export interface DashboardResolver {
  resolve(name: string): CompiledVisualization | undefined;
  knownNames(): Set<string>;
}

/** Simple `Map`-backed resolver — the common case. */
export class MapDashboardResolver implements DashboardResolver {
  private readonly map = new Map<string, CompiledVisualization>();

  static from(
    entries: Iterable<[string, CompiledVisualization]>,
  ): MapDashboardResolver {
    const r = new MapDashboardResolver();
    for (const [name, viz] of entries) {
      r.insert(name, viz);
    }
    return r;
  }

  insert(name: string, viz: CompiledVisualization): void {
    this.map.set(name, viz);
  }

  resolve(name: string): CompiledVisualization | undefined {
    return this.map.get(name);
  }

  knownNames(): Set<string> {
    return new Set(this.map.keys());
  }

  get size(): number {
    return this.map.size;
  }
}

/** Compile a parsed dashboard against a resolver. Runs validation
 * first and throws on any semantic failure. */
export function compileDashboard(
  d: AstDashboard,
  resolver: DashboardResolver,
): CompiledDashboard {
  const knownNames = resolver.knownNames();
  const errors = validateDashboard(d, knownNames);
  if (errors.length > 0) throw new VizIrCompileError(errors);

  const dashboardAuthorization = d.requires.map(lowerRequire);
  const filters: CompiledFilter[] = d.filters.map((f) => ({
    name: f.name,
    default: f.default,
    options: f.options.slice(),
  }));

  const referencedVisualizations: string[] = [];
  const panels: CompiledPanel[] = [];
  for (const p of d.panels) {
    const inner = resolver.resolve(p.visualizationRef);
    if (inner === undefined) {
      throw new VizIrCompileError([
        new VizIrValidateError(
          "undefined-visualization-ref",
          `resolver reported '${p.visualizationRef}' as known but resolve returned undefined (resolver map / knownNames out of sync)`,
          p.visualizationRefSpan,
        ),
      ]);
    }
    referencedVisualizations.push(p.visualizationRef);
    panels.push({
      title: p.title,
      visualizationRef: p.visualizationRef,
      visualization: inner,
      authorization: p.requires.map(lowerRequire),
    });
  }

  const selectionGraph: CompiledSelectionEdge[] = [];
  for (const p of d.panels) {
    for (const link of p.selectionLinks) {
      selectionGraph.push({ from: p.title, to: link.target });
    }
  }

  // Deterministic + deduplicated + sorted (matches Rust).
  const dedupRefs = Array.from(new Set(referencedVisualizations)).sort();

  return {
    name: d.name,
    version: d.version,
    dashboardAuthorization,
    filters,
    panels,
    selectionGraph,
    referencedVisualizations: dedupRefs,
  };
}

function lowerRequire(r: AstRequireRole): CompiledAuthorization {
  const roles = r.roles.slice();
  const quoted = roles.map(
    (name) => `"${name.replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`,
  );
  const predicate = `(in principal.role (role-set ${quoted.join(" ")}))`;
  return { kind: "require role in", roles, predicate };
}

/** Load a compiled dashboard from a JSON string (or already-parsed
 * object). Structural check ensures the shape has the fields a
 * runtime needs; downstream consumers get a typed `CompiledDashboard`. */
export function loadDashboard(
  input: string | Record<string, unknown>,
): CompiledDashboard {
  const raw =
    typeof input === "string"
      ? (JSON.parse(input) as Record<string, unknown>)
      : input;
  // Minimal structural check — reject obvious wrong shapes before a
  // consumer sees them. Not a full schema validator; the compiler is
  // the source of truth for the shape.
  if (typeof raw["name"] !== "string") {
    throw new TypeError("loadDashboard: 'name' field missing or not a string");
  }
  if (!Array.isArray(raw["panels"])) {
    throw new TypeError("loadDashboard: 'panels' field missing or not an array");
  }
  if (!Array.isArray(raw["filters"])) {
    throw new TypeError("loadDashboard: 'filters' field missing or not an array");
  }
  if (!Array.isArray(raw["dashboardAuthorization"])) {
    throw new TypeError(
      "loadDashboard: 'dashboardAuthorization' field missing or not an array",
    );
  }
  if (!Array.isArray(raw["selectionGraph"])) {
    throw new TypeError(
      "loadDashboard: 'selectionGraph' field missing or not an array",
    );
  }
  if (!Array.isArray(raw["referencedVisualizations"])) {
    throw new TypeError(
      "loadDashboard: 'referencedVisualizations' field missing or not an array",
    );
  }
  return raw as unknown as CompiledDashboard;
}

/** Convenience: parse a source + resolve sibling visualizations,
 * returning the compiled dashboard. Wrapper suited to build-time
 * flows that read a `.dashboard.viz` file. */
export function compileDashboardSource(
  source: string,
  resolver: DashboardResolver,
): CompiledDashboard {
  const top = parseTopLevel(source);
  if (top.kind !== "dashboard") {
    throw new VizIrCompileError([
      new VizIrValidateError(
        "no-panels",
        "compileDashboardSource: source does not declare a dashboard block",
        top.visualization.span,
      ),
    ]);
  }
  return compileDashboard(top.dashboard, resolver);
}
