// @vela/rich-text — public barrel.
//
// Consumers pull either from the root:
//
//   import { createEditor, bindToDocument } from "@vela/rich-text";
//
// or from subpaths for tighter tree-shaking:
//
//   import { createEditor } from "@vela/rich-text/editor";
//   import { bindToDocument } from "@vela/rich-text/doc-adapter";
//   import * as nodes from "@vela/rich-text/nodes";
//   import { renderEditorStateToHtml } from "@vela/rich-text/serialization";

export {
  createEditor,
  DEFAULT_THEME,
  type CreateEditorOptions,
  type VelaEditor,
} from "./editor.js";
export {
  bindToDocument,
  type BindToDocumentOptions,
  type BindingHandle,
} from "./doc-adapter.js";
export {
  makeEditorStateCell,
  type EditorStateCell,
} from "./reactive.js";
export {
  renderEditorStateToHtml,
  stringifyEditorState,
} from "./serialization.js";
export * from "./nodes/index.js";
