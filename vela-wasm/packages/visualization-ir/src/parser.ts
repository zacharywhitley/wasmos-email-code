// Pure-JS parser for the visualization IR — the browser-side
// (and CLI-side) mirror of `crates/wasmos-viz-ir/src/parser.rs`.
//
// The parse rules follow `docs/viz-ir/grammar.md` and the Rust
// implementation. Consumers wanting the Rust compiler's
// byte-identical output can invoke the `vela-viz-ir` CLI instead;
// this module exists so a browser-side dev tool or a Vite plugin
// can compile at bundle-time without shipping a Wasm component.

import type {
  IrColumnType,
  IrInteractionAction,
  IrInteractionEvent,
  IrMarkType,
} from "./types.js";

// ---------------------------------------------------------------------
// AST — internal shape the parser produces; the compiler lowers it.
// ---------------------------------------------------------------------

export interface Span {
  start: number;
  end: number;
}

export interface AstVisualization {
  span: Span;
  name: string;
  nameSpan: Span;
  sources: AstSource[];
  marks: AstMark[] | null;
  interactions: AstInteraction[] | null;
  style: AstStyle | null;
}

export interface AstSource {
  span: Span;
  name: string;
  query: string;
  columns: AstColumn[];
}

export interface AstColumn {
  span: Span;
  name: string;
  columnType: IrColumnType;
}

export interface AstMark {
  span: Span;
  markType: IrMarkType;
  bindings: AstBinding[];
}

export interface AstBinding {
  span: Span;
  channel: string;
  value: AstMarkValue;
}

export type AstMarkValue =
  | { kind: "column"; span: Span; name: string }
  | {
      kind: "role";
      span: Span;
      name: string;
      argColumn: string;
    };

export interface AstInteraction {
  span: Span;
  event: IrInteractionEvent;
  action: IrInteractionAction;
}

export interface AstStyle {
  span: Span;
  padding: number | null;
  axisRoles: string[];
}

// ---------------------------------------------------------------------
// Dashboard AST — mirrors `crates/wasmos-viz-ir/src/ast.rs`'s
// Dashboard / RequireRole / DashboardImport / Filter / Panel /
// SelectionLink structs.
// ---------------------------------------------------------------------

export type AstTopLevel =
  | { kind: "visualization"; visualization: AstVisualization }
  | { kind: "dashboard"; dashboard: AstDashboard };

export interface AstDashboard {
  span: Span;
  name: string;
  nameSpan: Span;
  version: string | null;
  versionSpan: Span | null;
  requires: AstRequireRole[];
  imports: AstDashboardImport[];
  filters: AstFilter[];
  panels: AstPanel[];
}

export interface AstRequireRole {
  span: Span;
  roles: string[];
}

export interface AstDashboardImport {
  span: Span;
  path: string;
  alias: string;
}

export interface AstFilter {
  span: Span;
  name: string;
  default: string;
  options: string[];
}

export interface AstPanel {
  span: Span;
  title: string;
  titleSpan: Span;
  requires: AstRequireRole[];
  visualizationRef: string;
  visualizationRefSpan: Span;
  selectionLinks: AstSelectionLink[];
}

export interface AstSelectionLink {
  span: Span;
  target: string;
  targetSpan: Span;
}

// ---------------------------------------------------------------------
// ParseError
// ---------------------------------------------------------------------

export class VizIrParseError extends Error {
  readonly span: Span;
  constructor(message: string, span: Span) {
    super(message);
    this.name = "VizIrParseError";
    this.span = span;
  }

  /** Rehydrate the error against the original source into a
   * `line X, column Y: msg` prefix. */
  display(source: string): string {
    const { line, column } = spanToLineCol(source, this.span.start);
    return `parse error at line ${line}, column ${column}: ${this.message}`;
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

// ---------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------

const KNOWN_COLUMN_TYPES: readonly IrColumnType[] = [
  "string",
  "number",
  "boolean",
  "temporal",
];
const KNOWN_MARK_TYPES: readonly IrMarkType[] = [
  "bar",
  "line",
  "scatter",
  "area",
  "point",
  "arc",
];
const KNOWN_INTERACTION_EVENTS: readonly IrInteractionEvent[] = [
  "hover",
  "click",
  "brush",
];
const KNOWN_INTERACTION_ACTIONS: readonly IrInteractionAction[] = [
  "highlight-mark",
  "emit-selection",
];

export function parse(source: string): AstVisualization {
  const top = parseTopLevel(source);
  if (top.kind === "dashboard") {
    throw new VizIrParseError(
      "expected top-level 'visualization' block; found 'dashboard' (use parseTopLevel for dashboard files)",
      top.dashboard.span,
    );
  }
  return top.visualization;
}

/** Parse a viz-IR source into a top-level construct — either a
 * `visualization` block (the shipped shape) or a `dashboard` block
 * (the Phase-3 analytics-dashboard extension). Mirrors
 * `parse_top_level` in `crates/wasmos-viz-ir/src/parser.rs`. */
export function parseTopLevel(source: string): AstTopLevel {
  const p = new Parser(source);
  p.skipWsAndComments();
  const top = p.parseTopLevelConstruct();
  p.skipWsAndComments();
  if (!p.eof()) {
    throw p.err("unexpected trailing content after top-level block");
  }
  return top;
}

class Parser {
  private pos = 0;

  constructor(private readonly src: string) {}

  eof(): boolean {
    return this.pos >= this.src.length;
  }

  private peek(): string | null {
    return this.pos < this.src.length ? this.src.charAt(this.pos) : null;
  }

  private bump(): string | null {
    const ch = this.peek();
    if (ch !== null) this.pos += 1;
    return ch;
  }

  err(message: string): VizIrParseError {
    const start = this.pos;
    const end = Math.min(this.src.length, start + 1);
    return new VizIrParseError(message, { start, end });
  }

  skipWsAndComments(): void {
    while (this.pos < this.src.length) {
      const ch = this.src.charAt(this.pos);
      if (isWs(ch)) {
        this.pos += 1;
        continue;
      }
      if (ch === "#") {
        while (this.pos < this.src.length && this.src.charAt(this.pos) !== "\n") {
          this.pos += 1;
        }
        continue;
      }
      return;
    }
  }

  private expectChar(ch: string, what: string): void {
    this.skipWsAndComments();
    const cur = this.peek();
    if (cur === ch) {
      this.pos += 1;
      return;
    }
    if (cur === null) {
      throw this.err(`expected '${ch}' (${what}), got end of file`);
    }
    throw this.err(`expected '${ch}' (${what}), got '${cur}'`);
  }

  private parseIdentifier(): { value: string; span: Span } {
    this.skipWsAndComments();
    const start = this.pos;
    const first = this.peek();
    if (first === null) {
      throw this.err("expected identifier, got end of file");
    }
    if (!isAsciiAlpha(first)) {
      throw this.err(`expected identifier, got '${first}'`);
    }
    this.pos += 1;
    while (this.pos < this.src.length) {
      const c = this.src.charAt(this.pos);
      if (isAsciiAlphaNumeric(c) || c === "_" || c === "-") {
        this.pos += 1;
      } else break;
    }
    const end = this.pos;
    return { value: this.src.slice(start, end), span: { start, end } };
  }

  private parseKeyword(expected: string): Span {
    const start = this.pos;
    const { value, span } = this.parseIdentifier();
    if (value !== expected) {
      throw new VizIrParseError(
        `expected keyword '${expected}', got '${value}'`,
        { start, end: span.end },
      );
    }
    return span;
  }

  private parseStringLiteral(): { value: string; span: Span } {
    this.skipWsAndComments();
    const start = this.pos;
    this.expectChar('"', "opening quote of string literal");
    let out = "";
    while (this.pos < this.src.length) {
      const ch = this.src.charAt(this.pos);
      if (ch === '"') break;
      if (ch === "\\") {
        this.pos += 1;
        const esc = this.src.charAt(this.pos);
        this.pos += 1;
        switch (esc) {
          case "n":
            out += "\n";
            break;
          case "t":
            out += "\t";
            break;
          case "r":
            out += "\r";
            break;
          case '"':
            out += '"';
            break;
          case "\\":
            out += "\\";
            break;
          default:
            throw new VizIrParseError(
              `unknown string escape: '\\${esc}'`,
              { start: this.pos - 1, end: this.pos },
            );
        }
      } else {
        out += ch;
        this.pos += 1;
      }
    }
    if (this.pos >= this.src.length) {
      throw this.err("unterminated string literal");
    }
    this.expectChar('"', "closing quote of string literal");
    return { value: out, span: { start, end: this.pos } };
  }

  private parseNumber(): { value: number; span: Span } {
    this.skipWsAndComments();
    const start = this.pos;
    if (this.peek() === "-") this.pos += 1;
    let sawDigits = false;
    while (this.pos < this.src.length && isDigit(this.src.charAt(this.pos))) {
      this.pos += 1;
      sawDigits = true;
    }
    if (this.peek() === ".") {
      this.pos += 1;
      while (this.pos < this.src.length && isDigit(this.src.charAt(this.pos))) {
        this.pos += 1;
        sawDigits = true;
      }
    }
    if (!sawDigits) {
      throw this.err("expected number");
    }
    const end = this.pos;
    const raw = this.src.slice(start, end);
    const n = Number(raw);
    if (Number.isNaN(n)) {
      throw new VizIrParseError(`invalid number '${raw}'`, { start, end });
    }
    return { value: n, span: { start, end } };
  }

  parseTopLevelConstruct(): AstTopLevel {
    this.skipWsAndComments();
    const start = this.pos;
    const first = this.peek();
    if (first === null) {
      throw this.err(
        "expected top-level 'visualization' or 'dashboard' block, got end of file",
      );
    }
    if (!isAsciiAlpha(first)) {
      throw this.err(
        `expected top-level 'visualization' or 'dashboard' block, got '${first}'`,
      );
    }
    const { value: kw, span: kwSpan } = this.parseIdentifier();
    if (kw === "visualization") {
      return {
        kind: "visualization",
        visualization: this.finishParseVisualization(start),
      };
    }
    if (kw === "dashboard") {
      return {
        kind: "dashboard",
        dashboard: this.finishParseDashboard(start),
      };
    }
    throw new VizIrParseError(
      `expected top-level 'visualization' or 'dashboard' block, got '${kw}'`,
      kwSpan,
    );
  }

  parseVisualization(): AstVisualization {
    const start = this.pos;
    this.parseKeyword("visualization");
    return this.finishParseVisualization(start);
  }

  /** Complete parsing a `visualization "name" { ... }` block whose
   * leading keyword has already been consumed. `start` is the byte
   * offset of the keyword. */
  private finishParseVisualization(start: number): AstVisualization {
    const nameLit = this.parseStringLiteral();
    this.expectChar("{", "opening visualization block");
    const sources: AstSource[] = [];
    let marks: AstMark[] | null = null;
    let interactions: AstInteraction[] | null = null;
    let style: AstStyle | null = null;

    while (true) {
      this.skipWsAndComments();
      const ch = this.peek();
      if (ch === "}") break;
      if (ch === null) {
        throw this.err("unexpected end of file inside visualization block");
      }
      const { value: kw, span: kwSpan } = this.parseIdentifier();
      switch (kw) {
        case "source":
          sources.push(this.parseSourceBlock(kwSpan));
          break;
        case "marks":
          if (marks !== null) {
            throw new VizIrParseError("duplicate 'marks' block", kwSpan);
          }
          marks = this.parseMarksBlock(kwSpan);
          break;
        case "interactions":
          if (interactions !== null) {
            throw new VizIrParseError("duplicate 'interactions' block", kwSpan);
          }
          interactions = this.parseInteractionsBlock(kwSpan);
          break;
        case "style":
          if (style !== null) {
            throw new VizIrParseError("duplicate 'style' block", kwSpan);
          }
          style = this.parseStyleBlock(kwSpan);
          break;
        default:
          throw new VizIrParseError(
            `unknown block '${kw}'; expected one of source / marks / interactions / style`,
            kwSpan,
          );
      }
    }
    this.expectChar("}", "closing visualization block");
    return {
      span: { start, end: this.pos },
      name: nameLit.value,
      nameSpan: nameLit.span,
      sources,
      marks,
      interactions,
      style,
    };
  }

  private parseSourceBlock(kwSpan: Span): AstSource {
    const { value: name } = this.parseIdentifier();
    this.expectChar("{", "opening source block");
    let query = "";
    let seenQuery = false;
    let columns: AstColumn[] = [];
    let seenColumns = false;
    while (true) {
      this.skipWsAndComments();
      if (this.peek() === "}") break;
      const { value: field, span: fieldSpan } = this.parseIdentifier();
      this.expectChar(":", "':' after source-block field");
      if (field === "query") {
        if (seenQuery) {
          throw new VizIrParseError(
            "duplicate 'query' field in source block",
            fieldSpan,
          );
        }
        seenQuery = true;
        query = this.parseStringLiteral().value;
      } else if (field === "columns") {
        if (seenColumns) {
          throw new VizIrParseError(
            "duplicate 'columns' field in source block",
            fieldSpan,
          );
        }
        seenColumns = true;
        columns = this.parseColumnsList();
      } else {
        throw new VizIrParseError(
          `unknown source field '${field}'; expected 'query' or 'columns'`,
          fieldSpan,
        );
      }
      this.eatFieldSeparator();
    }
    this.expectChar("}", "closing source block");
    if (!seenQuery) {
      throw new VizIrParseError("source block requires a 'query' field", kwSpan);
    }
    if (!seenColumns) {
      throw new VizIrParseError(
        "source block requires a 'columns' field",
        kwSpan,
      );
    }
    return {
      span: { start: kwSpan.start, end: this.pos },
      name,
      query,
      columns,
    };
  }

  private parseColumnsList(): AstColumn[] {
    this.expectChar("[", "opening columns list");
    const out: AstColumn[] = [];
    while (true) {
      this.skipWsAndComments();
      if (this.peek() === "]") break;
      const { value: colName, span: nameSpan } = this.parseIdentifier();
      this.expectChar(":", "':' after column name");
      const { value: typeStr, span: typeSpan } = this.parseIdentifier();
      if (!(KNOWN_COLUMN_TYPES as readonly string[]).includes(typeStr)) {
        throw new VizIrParseError(
          `unknown column type '${typeStr}'; expected one of string / number / boolean / temporal`,
          typeSpan,
        );
      }
      out.push({
        span: { start: nameSpan.start, end: typeSpan.end },
        name: colName,
        columnType: typeStr as IrColumnType,
      });
      this.skipWsAndComments();
      if (this.peek() === ",") {
        this.pos += 1;
      } else if (this.peek() === "]") {
        break;
      } else {
        throw this.err("expected ',' or ']' in columns list");
      }
    }
    this.expectChar("]", "closing columns list");
    return out;
  }

  private parseMarksBlock(kwSpan: Span): AstMark[] {
    this.expectChar("{", "opening marks block");
    const marks: AstMark[] = [];
    while (true) {
      this.skipWsAndComments();
      if (this.peek() === "}") break;
      const { value: markStr, span: markSpan } = this.parseIdentifier();
      if (!(KNOWN_MARK_TYPES as readonly string[]).includes(markStr)) {
        throw new VizIrParseError(
          `unknown mark type '${markStr}'; expected one of bar / line / scatter / area / point / arc (see docs/viz-ir/marks.md)`,
          markSpan,
        );
      }
      this.expectChar("{", "opening mark body");
      const bindings = this.parseMarkBindings();
      this.expectChar("}", "closing mark body");
      marks.push({
        span: { start: markSpan.start, end: this.pos },
        markType: markStr as IrMarkType,
        bindings,
      });
      this.eatFieldSeparator();
    }
    this.expectChar("}", "closing marks block");
    void kwSpan;
    return marks;
  }

  private parseMarkBindings(): AstBinding[] {
    const bindings: AstBinding[] = [];
    while (true) {
      this.skipWsAndComments();
      if (this.peek() === "}") break;
      const { value: channel, span: channelSpan } = this.parseIdentifier();
      this.expectChar(":", "':' after mark channel name");
      const value = this.parseMarkValue();
      const end = value.span.end;
      bindings.push({
        span: { start: channelSpan.start, end },
        channel,
        value,
      });
      this.eatFieldSeparator();
    }
    return bindings;
  }

  private parseMarkValue(): AstMarkValue {
    this.skipWsAndComments();
    const { value: first, span } = this.parseIdentifier();
    this.skipWsAndComments();
    if (this.peek() === "(") {
      this.pos += 1;
      this.skipWsAndComments();
      const { value: arg } = this.parseIdentifier();
      this.skipWsAndComments();
      this.expectChar(")", "closing role-function argument list");
      return {
        kind: "role",
        span: { start: span.start, end: this.pos },
        name: first,
        argColumn: arg,
      };
    }
    return { kind: "column", span, name: first };
  }

  private parseInteractionsBlock(kwSpan: Span): AstInteraction[] {
    this.expectChar("{", "opening interactions block");
    const out: AstInteraction[] = [];
    while (true) {
      this.skipWsAndComments();
      if (this.peek() === "}") break;
      const { value: evtStr, span: evtSpan } = this.parseIdentifier();
      if (!(KNOWN_INTERACTION_EVENTS as readonly string[]).includes(evtStr)) {
        throw new VizIrParseError(
          `unknown interaction event '${evtStr}'; expected one of hover / click / brush`,
          evtSpan,
        );
      }
      this.expectChar(":", "':' after interaction event");
      this.skipWsAndComments();
      const { value: actStr, span: actSpan } = this.parseIdentifier();
      if (!(KNOWN_INTERACTION_ACTIONS as readonly string[]).includes(actStr)) {
        throw new VizIrParseError(
          `unknown interaction action '${actStr}'; expected one of highlight-mark / emit-selection`,
          actSpan,
        );
      }
      out.push({
        span: { start: evtSpan.start, end: actSpan.end },
        event: evtStr as IrInteractionEvent,
        action: actStr as IrInteractionAction,
      });
      this.eatFieldSeparator();
    }
    this.expectChar("}", "closing interactions block");
    void kwSpan;
    return out;
  }

  private parseStyleBlock(kwSpan: Span): AstStyle {
    this.expectChar("{", "opening style block");
    let padding: number | null = null;
    let axisRoles: string[] = [];
    let seenAxes = false;
    while (true) {
      this.skipWsAndComments();
      if (this.peek() === "}") break;
      const { value: field, span: fieldSpan } = this.parseIdentifier();
      if (field === "padding") {
        this.expectChar(":", "':' after 'padding'");
        if (padding !== null) {
          throw new VizIrParseError(
            "duplicate 'padding' field in style block",
            fieldSpan,
          );
        }
        padding = this.parseNumber().value;
      } else if (field === "axes") {
        if (seenAxes) {
          throw new VizIrParseError(
            "duplicate 'axes' block in style block",
            fieldSpan,
          );
        }
        seenAxes = true;
        this.expectChar("{", "opening axes block");
        while (true) {
          this.skipWsAndComments();
          if (this.peek() === "}") break;
          const { value: roleName } = this.parseIdentifier();
          axisRoles.push(roleName);
          this.skipWsAndComments();
          if (this.peek() === ",") this.pos += 1;
        }
        this.expectChar("}", "closing axes block");
      } else {
        throw new VizIrParseError(
          `unknown style field '${field}'; expected 'padding' or 'axes'`,
          fieldSpan,
        );
      }
      this.eatFieldSeparator();
    }
    this.expectChar("}", "closing style block");
    return {
      span: { start: kwSpan.start, end: this.pos },
      padding,
      axisRoles,
    };
  }

  // -------------------------------------------------------------------
  // Dashboard: dashboard "name" version "x.y.z" { require|import|filter|panel* }
  // -------------------------------------------------------------------

  /** Complete parsing a `dashboard "name" { ... }` block whose leading
   * keyword has already been consumed. */
  private finishParseDashboard(start: number): AstDashboard {
    const nameLit = this.parseStringLiteral();
    const { value: version, span: versionSpan } = this.parseOptionalVersion();
    this.expectChar("{", "opening dashboard block");
    const requires: AstRequireRole[] = [];
    const imports: AstDashboardImport[] = [];
    const filters: AstFilter[] = [];
    const panels: AstPanel[] = [];

    while (true) {
      this.skipWsAndComments();
      const ch = this.peek();
      if (ch === "}") break;
      if (ch === null) {
        throw this.err("unexpected end of file inside dashboard block");
      }
      const { value: kw, span: kwSpan } = this.parseIdentifier();
      switch (kw) {
        case "require":
          requires.push(this.parseRequireRole(kwSpan));
          break;
        case "import":
          imports.push(this.parseDashboardImport(kwSpan));
          break;
        case "filter":
          filters.push(this.parseFilter(kwSpan));
          break;
        case "panel":
          panels.push(this.parsePanel(kwSpan));
          break;
        default:
          throw new VizIrParseError(
            `unknown dashboard clause '${kw}'; expected one of require / import / filter / panel`,
            kwSpan,
          );
      }
    }
    this.expectChar("}", "closing dashboard block");
    return {
      span: { start, end: this.pos },
      name: nameLit.value,
      nameSpan: nameLit.span,
      version,
      versionSpan,
      requires,
      imports,
      filters,
      panels,
    };
  }

  private parseOptionalVersion(): {
    value: string | null;
    span: Span | null;
  } {
    this.skipWsAndComments();
    const first = this.peek();
    if (first === null || !isAsciiAlpha(first)) {
      return { value: null, span: null };
    }
    const saved = this.pos;
    const { value: kw } = this.parseIdentifier();
    if (kw !== "version") {
      this.pos = saved;
      return { value: null, span: null };
    }
    const lit = this.parseStringLiteral();
    return { value: lit.value, span: lit.span };
  }

  private parseRequireRole(kwSpan: Span): AstRequireRole {
    this.parseKeyword("role");
    this.parseKeyword("in");
    this.expectChar("(", "opening role list");
    const roles: string[] = [];
    while (true) {
      this.skipWsAndComments();
      if (this.peek() === ")") break;
      roles.push(this.parseStringLiteral().value);
      this.skipWsAndComments();
      const c = this.peek();
      if (c === ",") {
        this.pos += 1;
        continue;
      }
      if (c === ")") break;
      throw this.err("expected ',' or ')' in role list");
    }
    this.expectChar(")", "closing role list");
    return { span: { start: kwSpan.start, end: this.pos }, roles };
  }

  private parseDashboardImport(kwSpan: Span): AstDashboardImport {
    const path = this.parseStringLiteral().value;
    this.parseKeyword("as");
    const alias = this.parseIdentifier().value;
    return {
      span: { start: kwSpan.start, end: this.pos },
      path,
      alias,
    };
  }

  private parseFilter(kwSpan: Span): AstFilter {
    const nameId = this.parseIdentifier();
    this.expectChar("{", "opening filter block");
    let defaultValue: string | null = null;
    let seenDefault = false;
    let options: string[] | null = null;
    let seenOptions = false;
    while (true) {
      this.skipWsAndComments();
      if (this.peek() === "}") break;
      const { value: field, span: fieldSpan } = this.parseIdentifier();
      this.expectChar(":", "':' after filter-block field");
      if (field === "default") {
        if (seenDefault) {
          throw new VizIrParseError(
            "duplicate 'default' field in filter block",
            fieldSpan,
          );
        }
        seenDefault = true;
        defaultValue = this.parseStringLiteral().value;
      } else if (field === "options") {
        if (seenOptions) {
          throw new VizIrParseError(
            "duplicate 'options' field in filter block",
            fieldSpan,
          );
        }
        seenOptions = true;
        this.expectChar("[", "opening filter options list");
        const opts: string[] = [];
        while (true) {
          this.skipWsAndComments();
          if (this.peek() === "]") break;
          opts.push(this.parseStringLiteral().value);
          this.skipWsAndComments();
          const c = this.peek();
          if (c === ",") {
            this.pos += 1;
            continue;
          }
          if (c === "]") break;
          throw this.err("expected ',' or ']' in filter options list");
        }
        this.expectChar("]", "closing filter options list");
        options = opts;
      } else {
        throw new VizIrParseError(
          `unknown filter field '${field}'; expected 'default' or 'options'`,
          fieldSpan,
        );
      }
      this.eatFieldSeparator();
    }
    this.expectChar("}", "closing filter block");
    if (defaultValue === null) {
      throw new VizIrParseError(
        `filter '${nameId.value}' requires a 'default' field`,
        kwSpan,
      );
    }
    if (options === null) {
      throw new VizIrParseError(
        `filter '${nameId.value}' requires an 'options' field`,
        kwSpan,
      );
    }
    return {
      span: { start: kwSpan.start, end: this.pos },
      name: nameId.value,
      default: defaultValue,
      options,
    };
  }

  private parsePanel(kwSpan: Span): AstPanel {
    const titleLit = this.parseStringLiteral();
    this.expectChar("{", "opening panel block");
    const requires: AstRequireRole[] = [];
    let visualizationRef: { value: string; span: Span } | null = null;
    const selectionLinks: AstSelectionLink[] = [];

    while (true) {
      this.skipWsAndComments();
      if (this.peek() === "}") break;
      const { value: kw, span: kwSpan2 } = this.parseIdentifier();
      switch (kw) {
        case "require":
          requires.push(this.parseRequireRole(kwSpan2));
          break;
        case "visualization":
          if (visualizationRef !== null) {
            throw new VizIrParseError(
              "duplicate 'visualization' clause in panel",
              kwSpan2,
            );
          }
          {
            const id = this.parseIdentifier();
            visualizationRef = { value: id.value, span: id.span };
          }
          break;
        case "link":
          selectionLinks.push(this.parseSelectionLink(kwSpan2));
          break;
        default:
          throw new VizIrParseError(
            `unknown panel clause '${kw}'; expected one of require / visualization / link`,
            kwSpan2,
          );
      }
    }
    this.expectChar("}", "closing panel block");
    if (visualizationRef === null) {
      throw new VizIrParseError(
        `panel '${titleLit.value}' requires a 'visualization <name>' clause`,
        kwSpan,
      );
    }
    return {
      span: { start: kwSpan.start, end: this.pos },
      title: titleLit.value,
      titleSpan: titleLit.span,
      requires,
      visualizationRef: visualizationRef.value,
      visualizationRefSpan: visualizationRef.span,
      selectionLinks,
    };
  }

  private parseSelectionLink(kwSpan: Span): AstSelectionLink {
    this.parseKeyword("selection");
    this.parseKeyword("to");
    const target = this.parseStringLiteral();
    return {
      span: { start: kwSpan.start, end: this.pos },
      target: target.value,
      targetSpan: target.span,
    };
  }

  private eatFieldSeparator(): void {
    while (
      this.pos < this.src.length &&
      (this.src.charAt(this.pos) === " " || this.src.charAt(this.pos) === "\t")
    ) {
      this.pos += 1;
    }
    if (this.peek() === ",") this.pos += 1;
  }
}

function isWs(ch: string): boolean {
  return ch === " " || ch === "\t" || ch === "\n" || ch === "\r";
}
function isAsciiAlpha(ch: string): boolean {
  return (ch >= "a" && ch <= "z") || (ch >= "A" && ch <= "Z");
}
function isAsciiAlphaNumeric(ch: string): boolean {
  return isAsciiAlpha(ch) || isDigit(ch);
}
function isDigit(ch: string): boolean {
  return ch >= "0" && ch <= "9";
}
