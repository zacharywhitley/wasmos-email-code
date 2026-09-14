// Vela block registry — paragraph.
//
// Reuses Lexical's built-in `ParagraphNode` (auto-registered by
// `createEditor` — a plain paragraph is the fallback when nothing
// else applies). Re-exported here for symmetry with the other block
// files and so consumers importing `@vela/rich-text/nodes` see one
// consistent surface.

export {
  $createParagraphNode,
  $isParagraphNode,
  ParagraphNode,
} from "lexical";
export type { SerializedParagraphNode } from "lexical";
