// @vela/cli — public library entry.
//
// The bin is `./dist/bin.js`; this entry re-exports the pieces the
// unit tests drive and would let a caller embed the scaffolder /
// catalog / inspect logic inside a larger tool. Every subcommand
// exposes both a pure "planner" (renderProject / renderTemplate /
// buildTree / add({dryRun}) / inspectProject) and a bin-side
// `run*(positional, flags)` wrapper that returns an exit code.

export {
  init,
  renderProject,
  type InitOptions,
  type ProviderName,
  type AuthzName,
  type RenderedFile,
  ALL_PROVIDERS,
  ALL_AUTHZ,
} from "./init.js";

export {
  parseArgs,
  type ParsedArgs,
  boolFlag,
  stringFlag,
} from "./argparse.js";

export { dispatch } from "./bin.js";

export {
  runVersion,
  readCliVersion,
} from "./commands/version.js";

export {
  runCreate,
  create,
  findPnpmWorkspaceRoot,
  type CreateOptions,
  type CreateResult,
} from "./commands/create.js";

export {
  renderTemplate,
  rangeFor,
  ALL_TEMPLATES,
  VITE_VERSION,
  GITIGNORE,
  type TemplateName,
  type DepRange,
  type TemplateRenderOptions,
} from "./templates/index.js";
