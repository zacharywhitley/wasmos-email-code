// Compiler — lowers the parsed AST into `CompiledVisualization`.
// Byte-identical JSON emit to the Rust compiler for the same source.

import type {
  AstBinding,
  AstInteraction,
  AstMark,
  AstSource,
  AstStyle,
  AstVisualization,
} from "./parser.js";
import { parse } from "./parser.js";
import type {
  CompiledEncoding,
  CompiledInteraction,
  CompiledMark,
  CompiledSource,
  CompiledStyle,
  CompiledVisualization,
} from "./types.js";
import { validate, VizIrValidateError, ChartPaletteRoles } from "./validate.js";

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
