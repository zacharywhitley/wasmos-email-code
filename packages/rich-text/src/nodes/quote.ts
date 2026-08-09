// Vela block registry — quote.
//
// Reuses `@lexical/rich-text`'s `QuoteNode`. Markdown shortcut `> `
// (from the default `@lexical/markdown` shortcut set) creates one.

export { $createQuoteNode, $isQuoteNode, QuoteNode } from "@lexical/rich-text";
export type { SerializedQuoteNode } from "@lexical/rich-text";
