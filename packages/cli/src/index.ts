// @vela/cli — public library entry.
//
// The bin is `./dist/cli.js`; this entry re-exports the pieces the
// golden-path unit test drives (dry-run rendering) and would let a
// caller embed the scaffolder inside a larger tool (e.g. a
// higher-level "create-wasmos-app" command).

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
