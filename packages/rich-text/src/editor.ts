// @vela/rich-text — editor construction.
//
// `createEditor(rootEl, options?)` returns a `VelaEditor` handle that
// wraps Lexical's vanilla core with the Vela block registry,
// standard theme classes, and Markdown-shortcut wiring. The handle
// exposes a small surface:
//
//   - `stateCell(): ReadonlyCell<SerializedEditorState>` — reactive
//     bridge for consumers (auto-save, word-count, dirty-flag).
//   - `serialize(): SerializedEditorState` — canonical JSON shape.
//   - `serializeToMarkdown(): string` / `serializeToHtml(): string`
//     — export helpers.
//   - `deserialize(state): void` — replace state with the given JSON
//     (used by `bindToDocument` on incoming patches + initial load).
//   - `dispose(): void` — tear down every listener the editor
//     registered; safe to call twice.
//   - `.lexical` — the raw `LexicalEditor` instance. Documented as
//     an ESCAPE HATCH (per plan-doc design call §"Design calls to
//     make at landing time"): consumers extending Vela with custom
//     Lexical nodes / plugins reach for this; the trade-off is
//     tight coupling to Lexical's API surface.
//
// The `options` bag lets callers pin theme classes, disable Markdown
// shortcuts, opt out of the built-in code highlighter, or provide a
// custom error handler.

import {
  createEditor as createLexicalEditor,
  type CreateEditorArgs,
  type EditorThemeClasses,
  type LexicalEditor,
  type SerializedEditorState,
} from "lexical";
import { registerRichText } from "@lexical/rich-text";
import { registerList } from "@lexical/list";
import { registerCodeHighlighting } from "@lexical/code";
import {
  $convertToMarkdownString,
  $convertFromMarkdownString,
  registerMarkdownShortcuts,
  TRANSFORMERS,
  type Transformer,
} from "@lexical/markdown";
import { mergeRegister } from "@lexical/utils";

import { nodeClasses } from "./nodes/index.js";
import {
  setAmbientHighlighter,
  type CodeBlockHighlighter,
} from "./nodes/code.js";
import { setAmbientImageLoader, type ImageLoader } from "./nodes/image.js";
import { makeEditorStateCell, type EditorStateCell } from "./reactive.js";
import { renderEditorStateToHtml } from "./serialization.js";
import type { ReadonlyCell } from "@vela/reactive";

/** Options for `createEditor`. Every field is optional. */
export interface CreateEditorOptions {
  /**
   * Editor namespace — passed through to Lexical. Distinct namespaces
   * keep sibling editors on the same page from cross-firing commands.
   * Defaults to `"vela-rich-text"`.
   */
  namespace?: string;
  /**
   * Whether the editor accepts input. Defaults to `true`. Set to
   * `false` to render a view-only document (the plan-doc's revocation
   * story leans on this).
   */
  editable?: boolean;
  /**
   * Custom theme classes. Merged into the Vela default theme; caller
   * wins on key collision.
   */
  theme?: EditorThemeClasses;
  /**
   * Error handler for Lexical's internal errors. Defaults to
   * `console.error`. Wire this to your telemetry sink.
   */
  onError?: (err: Error) => void;
  /**
   * Register the built-in Markdown shortcut set (`**` bold, `#`
   * headings, `- ` bullets, `> ` quotes, etc). Defaults to `true`.
   * Set to `false` to opt out entirely; pass a custom `Transformer[]`
   * to trade the default set for your own.
   */
  markdownShortcuts?: boolean | Transformer[];
  /**
   * Register `@lexical/code`'s in-place syntax-highlighting driver
   * (a Prism-backed tokenizer that produces `CodeHighlightNode`
   * children inside every `CodeNode`). Defaults to `true`.
   * Independent of the `CodeBlockNode` DecoratorNode's ambient
   * highlighter, which is set separately below.
   */
  nativeCodeHighlighting?: boolean;
  /**
   * Ambient highlighter for the Vela `CodeBlockNode` decorator. Wire
   * this to `@vela/code-render`'s `highlight()` (or a wrapper). If
   * omitted, `CodeBlockNode` blocks render as plain `<pre><code>`
   * shells.
   */
  codeBlockHighlighter?: CodeBlockHighlighter | null;
  /**
   * Ambient image loader for the Vela `ImageNode` decorator. Wire
   * this to `@wasmos/blob-store`'s `get()` (wrapped to produce a
   * URL). If omitted, `ImageNode` blocks fall back to any
   * `initialDataUrl` set on construction, or an empty `<img>`.
   */
  imageLoader?: ImageLoader | null;
  /**
   * Additional Lexical node classes to register. Merged with the
   * Vela block registry. Use this to add a caller-specific block
   * type (poll / mention / spreadsheet) without forking the Vela
   * package.
   */
  additionalNodes?: CreateEditorArgs["nodes"];
}

/**
 * Vela's default theme classes. Every class is prefixed
 * `vela-rich-text-` so a page can style them without collision.
 * Merged with caller-supplied `theme` (caller wins).
 */
export const DEFAULT_THEME: EditorThemeClasses = {
  paragraph: "vela-rich-text-paragraph",
  quote: "vela-rich-text-quote",
  heading: {
    h1: "vela-rich-text-heading-h1",
    h2: "vela-rich-text-heading-h2",
    h3: "vela-rich-text-heading-h3",
    h4: "vela-rich-text-heading-h4",
    h5: "vela-rich-text-heading-h5",
    h6: "vela-rich-text-heading-h6",
  },
  list: {
    ul: "vela-rich-text-list-ul",
    ol: "vela-rich-text-list-ol",
    listitem: "vela-rich-text-list-item",
    checklist: "vela-rich-text-list-check",
  },
  text: {
    bold: "vela-rich-text-bold",
    italic: "vela-rich-text-italic",
    underline: "vela-rich-text-underline",
    strikethrough: "vela-rich-text-strikethrough",
    code: "vela-rich-text-inline-code",
    subscript: "vela-rich-text-subscript",
    superscript: "vela-rich-text-superscript",
  },
  code: "vela-rich-text-code",
  codeBlock: "vela-rich-text-code-block",
  callout: "vela-rich-text-callout",
};

/**
 * Vela's editor handle. Wraps Lexical's `LexicalEditor` with the
 * Vela-shaped surface. `.lexical` is the escape hatch.
 */
export interface VelaEditor {
  /**
   * The reactive cell holding the current `SerializedEditorState`.
   * Consumers `derive` / `compute` / `.subscribe(...)` off this.
   * Fires on every accepted Lexical update.
   */
  stateCell(): ReadonlyCell<SerializedEditorState>;
  /** Snapshot the current editor state as JSON. Cheap. */
  serialize(): SerializedEditorState;
  /**
   * Export the current state as a Markdown string. Best-effort —
   * Callout / Embed / Image blocks are lossy in Markdown (they
   * degrade to a plain paragraph with their `data-*` attributes
   * preserved as comments so a caller with the Vela block registry
   * can round-trip them; a Markdown-only consumer sees a plain
   * paragraph).
   */
  serializeToMarkdown(): string;
  /**
   * Export the current state as an HTML string. Deterministic —
   * every block type has a defined `exportDOM` path.
   */
  serializeToHtml(): string;
  /** Replace the editor state with the given `SerializedEditorState`. */
  deserialize(state: SerializedEditorState): void;
  /**
   * Load a Markdown string into the editor. Uses the same
   * transformer set as the shortcut path (or the caller-supplied
   * `markdownShortcuts` bag if a `Transformer[]` was passed at
   * construction).
   */
  loadFromMarkdown(markdown: string): void;
  /**
   * Set the editable flag on the underlying Lexical editor.
   * Callers hooking into a D-013 grant revocation call this with
   * `false` to drop to view-only.
   */
  setEditable(editable: boolean): void;
  /** Whether the editor is currently editable. */
  isEditable(): boolean;
  /** Tear down every listener + reactive binding this editor owns. */
  dispose(): void;
  /**
   * Escape hatch to the underlying Lexical editor. Use this to
   * register custom commands / mutations / node transforms. NOT
   * part of Vela's stable surface — a future Vela major may
   * insulate this away, at which point callers reaching through it
   * are on the hook to adapt.
   */
  readonly lexical: LexicalEditor;
}

/**
 * Create a Vela-shaped editor mounted at `rootEl` (a
 * `contenteditable`-hosting element). Returns a `VelaEditor`
 * handle.
 */
export function createEditor(
  rootEl: HTMLElement,
  options: CreateEditorOptions = {},
): VelaEditor {
  const theme = mergeTheme(DEFAULT_THEME, options.theme);
  const namespace = options.namespace ?? "vela-rich-text";
  const editable = options.editable ?? true;
  const onError = options.onError ?? ((err: Error) => console.error(err));

  const nodes = [...nodeClasses(), ...(options.additionalNodes ?? [])];

  // Wire ambient loaders BEFORE construction — decorator nodes read
  // them at createDOM time. If a caller omits either, the wiring
  // stays whatever the ambient module has (a page mounting multiple
  // editors that each want their own loader should pin them per
  // editor via the escape hatch).
  if (options.codeBlockHighlighter !== undefined) {
    setAmbientHighlighter(options.codeBlockHighlighter);
  }
  if (options.imageLoader !== undefined) {
    setAmbientImageLoader(options.imageLoader);
  }

  const lexical = createLexicalEditor({
    namespace,
    nodes,
    theme,
    editable,
    onError,
  });
  lexical.setRootElement(rootEl);

  // Register the standard rich-text feature set (paragraph +
  // heading + list + quote + Markdown shortcuts + native code
  // highlighting). Each register call returns a disposer; we merge
  // them into one root disposer via `mergeRegister`.
  const shortcuts = resolveMarkdownShortcuts(options.markdownShortcuts);
  const disposers: Array<() => void> = [];
  disposers.push(registerRichText(lexical));
  disposers.push(registerList(lexical));
  if (options.nativeCodeHighlighting !== false) {
    disposers.push(registerCodeHighlighting(lexical));
  }
  if (shortcuts) {
    disposers.push(registerMarkdownShortcuts(lexical, shortcuts));
  }

  const stateBridge: EditorStateCell = makeEditorStateCell(lexical);
  disposers.push(() => stateBridge.dispose());

  const rootDisposer = mergeRegister(...disposers);
  let disposed = false;

  // Keep a stable reference to `shortcuts` so `loadFromMarkdown`
  // uses the same transformer set as the shortcut path.
  const activeTransformers: Transformer[] = shortcuts ?? TRANSFORMERS;

  return {
    stateCell(): ReadonlyCell<SerializedEditorState> {
      return stateBridge.cell;
    },
    serialize(): SerializedEditorState {
      return lexical.getEditorState().toJSON();
    },
    serializeToMarkdown(): string {
      let out = "";
      lexical.getEditorState().read(() => {
        out = $convertToMarkdownString(activeTransformers);
      });
      return out;
    },
    serializeToHtml(): string {
      return renderEditorStateToHtml(lexical.getEditorState().toJSON());
    },
    deserialize(state: SerializedEditorState): void {
      const parsed = lexical.parseEditorState(state);
      lexical.setEditorState(parsed);
    },
    loadFromMarkdown(markdown: string): void {
      lexical.update(
        () => {
          $convertFromMarkdownString(markdown, activeTransformers);
        },
        { discrete: true },
      );
    },
    setEditable(next: boolean): void {
      lexical.setEditable(next);
    },
    isEditable(): boolean {
      return lexical.isEditable();
    },
    dispose(): void {
      if (disposed) return;
      disposed = true;
      rootDisposer();
      lexical.setRootElement(null);
    },
    lexical,
  };
}

// ---------------------------------------------------------------------------
// Theme merging + option normalization
// ---------------------------------------------------------------------------

function mergeTheme(
  base: EditorThemeClasses,
  override: EditorThemeClasses | undefined,
): EditorThemeClasses {
  if (!override) return base;
  const merged: Record<string, unknown> = { ...base };
  for (const [k, v] of Object.entries(override)) {
    const current = merged[k];
    if (
      current &&
      typeof current === "object" &&
      !Array.isArray(current) &&
      v &&
      typeof v === "object" &&
      !Array.isArray(v)
    ) {
      merged[k] = { ...(current as Record<string, unknown>), ...(v as Record<string, unknown>) };
    } else {
      merged[k] = v;
    }
  }
  return merged as EditorThemeClasses;
}

function resolveMarkdownShortcuts(
  opt: CreateEditorOptions["markdownShortcuts"],
): Transformer[] | null {
  if (opt === false) return null;
  if (Array.isArray(opt)) return opt;
  return TRANSFORMERS;
}
