// @vela/code-render — syntax highlighting + git-diff rendering.
//
// Public barrel. Two async functions and their option types:
//
//   import { highlight, diff } from "@vela/code-render";
//
// Or import individual entrypoints for a smaller bundle:
//
//   import { highlight } from "@vela/code-render/syntax";
//   import { diff }      from "@vela/code-render/diff";
//
// Both entrypoints stay tree-shakable — a page pulling only
// `highlight` never pays for the `diff` module + its jsdiff
// dependency, and vice versa.

export {
    highlight,
    preloadLanguages,
    preloadThemes,
    isBundledLanguage,
    isBundledTheme,
} from "./syntax.js";
export { diff } from "./diff.js";
export { DEFAULT_THEME, DEFAULT_THEMES, resolveTheme } from "./theme.js";
export type { DiffOptions, HighlightOptions } from "./types.js";
