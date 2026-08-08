// @wasmos/visualization-ir — public surface.
//
// Consumers import from this barrel; the parser / validator /
// compiler modules are internal implementation details. A build
// pipeline uses `compileSource` (or the `vela-viz-ir` CLI) to
// convert a `.viz` source into a `CompiledVisualization` JSON
// object; a runtime consumer passes that object to
// `<vela-chart>`'s setVisualization method.

export { parse, VizIrParseError } from "./parser.js";
export type {
  AstBinding,
  AstColumn,
  AstInteraction,
  AstMark,
  AstMarkValue,
  AstSource,
  AstStyle,
  AstVisualization,
  Span,
} from "./parser.js";

export {
  validate,
  VizIrValidateError,
  ChartPaletteRoles,
} from "./validate.js";
export type { ValidateErrorKind } from "./validate.js";

export { compile, compileSource, VizIrCompileError } from "./compile.js";

export type {
  CompiledColumn,
  CompiledEncoding,
  CompiledEncodingValue,
  CompiledInteraction,
  CompiledMark,
  CompiledSource,
  CompiledStyle,
  CompiledVisualization,
  IrColumnType,
  IrInteractionAction,
  IrInteractionEvent,
  IrMarkType,
} from "./types.js";
