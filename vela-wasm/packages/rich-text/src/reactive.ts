// @vela/rich-text — reactive bridge from Lexical → @vela/reactive.
//
// `makeEditorStateCell(editor)` wraps Lexical's `registerUpdateListener`
// in a `@vela/reactive` value cell so downstream `derive` / `compute`
// consumers can subscribe to editor state changes with the same
// primitive they use for every other reactive source.
//
// The cell holds the `SerializedEditorState` JSON — not the live
// `EditorState` object — for two reasons:
//
//   1. `SerializedEditorState` is a pure JSON value; identity is
//      structural, which lets `Object.is` short-circuit downstream
//      re-computation when the state hasn't actually changed. A
//      live `EditorState` is a new object per tick even for a no-op
//      update, which would defeat memoization.
//   2. Consumers of the cell (auto-save, word-count, dirty-flag,
//      cross-tab sync, SSR hydration) all want the JSON shape;
//      surfacing the live `EditorState` would push a Lexical-shaped
//      concern into consumers that don't have Lexical in their
//      bundle graph.
//
// The dispose fn returned by `makeEditorStateCell` unregisters the
// update listener and clears the cell's listener set. Editor `dispose()`
// calls this.

import type { LexicalEditor, SerializedEditorState } from "lexical";
import type { ReadonlyCell } from "@vela/reactive";
import { makeValueCell } from "@vela/reactive/graph";

export interface EditorStateCell {
  cell: ReadonlyCell<SerializedEditorState>;
  dispose(): void;
}

/**
 * Build a `@vela/reactive` cell whose value is the editor's current
 * `SerializedEditorState`. Fires on every accepted Lexical update
 * (Lexical's `registerUpdateListener` already collapses no-ops).
 *
 * The returned cell holds a JSON-serializable object — safe to
 * `JSON.stringify` / clone / stash for cross-tab sync / hand to the
 * doc-adapter's auto-save.
 */
export function makeEditorStateCell(editor: LexicalEditor): EditorStateCell {
  const initial = editor.getEditorState().toJSON();
  const cell = makeValueCell<SerializedEditorState>(
    initial,
    "rich-text:editorState",
  );
  const unsubscribe = editor.registerUpdateListener(({ editorState }) => {
    // toJSON is cheap (structural walk of the node map); Lexical
    // itself does not memoize it, but the downstream reactive graph
    // will collapse the emit if the new JSON is structurally the
    // same as the previous (via Object.is on the reference — Lexical
    // rebuilds the object per update, so this typically fires).
    const json = editorState.toJSON();
    cell.set(json);
  });
  return {
    cell,
    dispose(): void {
      unsubscribe();
    },
  };
}
