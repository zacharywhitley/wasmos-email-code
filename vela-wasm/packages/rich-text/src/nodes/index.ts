// Barrel for the Vela block registry. Each file wraps or defines a
// Lexical node class that participates in the editor. `nodeClasses()`
// returns the array a caller passes into `createEditor({ nodes: ... })`
// — the Lexical constructor requires every non-built-in node to be
// registered here or it throws on parse.

import type { Klass, LexicalNode } from "lexical";
import { HeadingNode, QuoteNode } from "@lexical/rich-text";
import { ListItemNode, ListNode } from "@lexical/list";
import { CodeHighlightNode, CodeNode as NativeCodeNode } from "@lexical/code";
import { LinkNode } from "@lexical/link";

import { CodeBlockNode } from "./code.js";
import { ImageNode } from "./image.js";
import { EmbedNode } from "./embed.js";
import { CalloutNode } from "./callout.js";
import { HorizontalRuleNode } from "./divider.js";

export * from "./paragraph.js";
export * from "./heading.js";
export * from "./list.js";
export * from "./quote.js";
export * from "./code.js";
export * from "./image.js";
export * from "./embed.js";
export * from "./callout.js";
export * from "./divider.js";

/**
 * Returns the full list of Lexical node classes the Vela block
 * registry ships. Passed to `createEditor({ nodes: ... })`.
 *
 * ORDER MATTERS in one narrow sense: `NativeCodeNode` must be
 * registered alongside `CodeHighlightNode` (which is a child of a
 * `NativeCodeNode`) so the tokenizer can rebuild the tree after a
 * language switch. The list here places them adjacent for clarity.
 */
export function nodeClasses(): ReadonlyArray<Klass<LexicalNode>> {
  return [
    HeadingNode,
    QuoteNode,
    ListNode,
    ListItemNode,
    NativeCodeNode,
    CodeHighlightNode,
    LinkNode,
    CodeBlockNode,
    ImageNode,
    EmbedNode,
    CalloutNode,
    HorizontalRuleNode,
  ];
}
