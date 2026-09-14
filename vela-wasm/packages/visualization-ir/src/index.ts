// @wasmos/visualization-ir — public surface.
//
// Consumers import from this barrel; the parser / validator /
// compiler modules are internal implementation details. A build
// pipeline uses `compileSource` (or the `vela-viz-ir` CLI) to
// convert a `.viz` source into a `CompiledVisualization` JSON
// object; a runtime consumer passes that object to
// `<vela-chart>`'s setVisualization method.

export { parse, parseTopLevel, VizIrParseError } from "./parser.js";
export type {
  AstBinding,
  AstColumn,
  AstDashboard,
  AstDashboardImport,
  AstFilter,
  AstInteraction,
  AstMark,
  AstMarkValue,
  AstPanel,
  AstRequireRole,
  AstSelectionLink,
  AstSource,
  AstStyle,
  AstTopLevel,
  AstVisualization,
  Span,
} from "./parser.js";

export {
  validate,
  validateDashboard,
  VizIrValidateError,
  ChartPaletteRoles,
} from "./validate.js";
export type { ValidateErrorKind } from "./validate.js";

export {
  compile,
  compileDashboard,
  compileDashboardSource,
  compileSource,
  loadDashboard,
  MapDashboardResolver,
  VizIrCompileError,
} from "./compile.js";
export type { DashboardResolver } from "./compile.js";

export type {
  CompiledAuthorization,
  CompiledColumn,
  CompiledDashboard,
  CompiledEncoding,
  CompiledEncodingValue,
  CompiledFilter,
  CompiledInteraction,
  CompiledMark,
  CompiledPanel,
  CompiledSelectionEdge,
  CompiledSource,
  CompiledStyle,
  CompiledVisualization,
  IrColumnType,
  IrInteractionAction,
  IrInteractionEvent,
  IrMarkType,
} from "./types.js";
