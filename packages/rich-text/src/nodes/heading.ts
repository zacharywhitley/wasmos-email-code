// Vela block registry — heading.
//
// Reuses `@lexical/rich-text`'s `HeadingNode`. Vela exposes h1-h4
// out of the box (h5/h6 remain available in the underlying node but
// aren't part of the default Vela shortcut surface); the shortcut
// path in `src/editor.ts` binds Markdown `# ` .. `#### ` to these
// four tags via the existing `@lexical/markdown` shortcut set.
//
// Re-exports the node class so callers importing
// `@vela/rich-text/nodes` see a single consistent surface.

export {
  $createHeadingNode,
  $isHeadingNode,
  HeadingNode,
} from "@lexical/rich-text";
export type { HeadingTagType, SerializedHeadingNode } from "@lexical/rich-text";

/**
 * The heading tags Vela's default keyboard shortcut set binds
 * (`# `, `## `, `### `, `#### `). h5 / h6 remain constructible via
 * the underlying `HeadingNode` for callers that opt in explicitly.
 */
export const VELA_HEADING_TAGS = ["h1", "h2", "h3", "h4"] as const;
