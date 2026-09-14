// Vela block registry — code block.
//
// Vela ships TWO code representations:
//
//   - Lexical's native `@lexical/code` `CodeNode` — an `ElementNode`
//     that hosts `CodeHighlightNode` children for in-place syntax
//     highlighting. This is the shape you want for a code block a
//     user is actively editing (typing dispatches tokenization).
//     Re-exported here as `NativeCodeNode` for callers who need it.
//
//   - `CodeBlockNode` — a Vela `DecoratorNode` that stores a plain
//     text buffer + optional language and renders via
//     `@vela/code-render`'s `highlight()` at render time. This is
//     the shape you want for a code block that is display-first
//     (embedded snippet, non-authored region, or a block that
//     round-trips through serialization without a live editor
//     attached).
//
// Both satisfy the plan doc's "code" block type. Consumers pick per
// mount. The Markdown fence (```lang ... ```) shortcut path in the
// default `@lexical/markdown` set inserts a native `CodeNode` — the
// `CodeBlockNode` decorator is inserted programmatically or via
// deserialization of an already-authored state.

import type {
  DOMExportOutput,
  EditorConfig,
  LexicalEditor,
  LexicalNode,
  LexicalUpdateJSON,
  NodeKey,
  SerializedLexicalNode,
  Spread,
} from "lexical";
import { $applyNodeReplacement, DecoratorNode } from "lexical";

export {
  $createCodeNode as $createNativeCodeNode,
  $isCodeNode as $isNativeCodeNode,
  CodeNode as NativeCodeNode,
  CodeHighlightNode,
  registerCodeHighlighting,
} from "@lexical/code";
export type { SerializedCodeNode as SerializedNativeCodeNode } from "@lexical/code";

/**
 * Serialized shape for `CodeBlockNode`. Stored as opaque JSON on the
 * Lexical `SerializedEditorState`.
 */
export type SerializedCodeBlockNode = Spread<
  {
    code: string;
    language: string | null;
  },
  SerializedLexicalNode
>;

/**
 * Called by `CodeBlockNode.createDOM` on `<pre>` mount + on every
 * `updateDOM`. Injectable so tests can pass a synchronous stub in
 * place of the async `@vela/code-render` `highlight()`.
 *
 * Return `Promise<string>` (an HTML string) OR a plain string
 * (already-highlighted). If the promise rejects, the block falls
 * back to a plain `<pre><code>` shell with the raw text — the
 * failure mode is a readable-but-unstyled block, never a hard error.
 */
export type CodeBlockHighlighter = (
  code: string,
  language: string | null,
) => Promise<string> | string;

let ambientHighlighter: CodeBlockHighlighter | null = null;

/**
 * Register the highlighter every `CodeBlockNode` instance uses. Wire
 * this once at editor construction to the `@vela/code-render`
 * `highlight()` function (or a caller-supplied wrapper that pins a
 * theme + line-number preference).
 *
 * Passing `null` clears the highlighter; blocks fall back to a plain
 * `<pre><code>` render.
 */
export function setAmbientHighlighter(fn: CodeBlockHighlighter | null): void {
  ambientHighlighter = fn;
}

/**
 * The currently-registered highlighter. Exposed for the editor's
 * builder to pin the setting per-instance if it wants to.
 * @internal
 */
export function getAmbientHighlighter(): CodeBlockHighlighter | null {
  return ambientHighlighter;
}

/**
 * Custom Vela decorator for a display-first code block. Stores a
 * plain text buffer + a language tag; renders via the ambient
 * `@vela/code-render` `highlight()`.
 *
 * `decorate()` returns the current text — vanilla Lexical stores the
 * value on `_decorators`; the actual DOM shape is owned by
 * `createDOM` + `updateDOM`, which write into a `<pre>` element and
 * kick an async highlight refresh.
 */
export class CodeBlockNode extends DecoratorNode<string> {
  /** @internal */ __code: string;
  /** @internal */ __language: string | null;

  static override getType(): string {
    return "vela-code-block";
  }

  static override clone(node: CodeBlockNode): CodeBlockNode {
    return new CodeBlockNode(node.__code, node.__language, node.__key);
  }

  constructor(code = "", language: string | null = null, key?: NodeKey) {
    super(key);
    this.__code = code;
    this.__language = language;
  }

  getCode(): string {
    return this.getLatest().__code;
  }

  setCode(code: string): this {
    const self = this.getWritable();
    self.__code = code;
    return self;
  }

  getLanguage(): string | null {
    return this.getLatest().__language;
  }

  setLanguage(language: string | null): this {
    const self = this.getWritable();
    self.__language = language;
    return self;
  }

  override createDOM(config: EditorConfig, _editor: LexicalEditor): HTMLElement {
    const wrapper = document.createElement("pre");
    const codeClass = (config.theme as Record<string, unknown>)["codeBlock"];
    wrapper.className =
      typeof codeClass === "string" ? codeClass : "vela-rich-text-code-block";
    if (this.__language) wrapper.setAttribute("data-language", this.__language);
    wrapper.setAttribute("data-vela-block", "code");
    const code = document.createElement("code");
    code.textContent = this.__code;
    wrapper.appendChild(code);
    void this._paintHighlight(wrapper);
    return wrapper;
  }

  override updateDOM(prev: this, dom: HTMLElement, _config: EditorConfig): boolean {
    if (prev.__code === this.__code && prev.__language === this.__language) {
      return false;
    }
    if (this.__language) {
      dom.setAttribute("data-language", this.__language);
    } else {
      dom.removeAttribute("data-language");
    }
    // Repaint plaintext synchronously so a caller reading `.textContent`
    // during the same tick sees the new code, then queue the highlight.
    const code = dom.querySelector("code");
    if (code) code.textContent = this.__code;
    void this._paintHighlight(dom);
    return false;
  }

  private async _paintHighlight(root: HTMLElement): Promise<void> {
    const h = ambientHighlighter;
    if (!h) return;
    try {
      const html = await h(this.__code, this.__language);
      // If the node was re-created between the async boundary, the
      // ambient DOM under `root` may already have been detached — the
      // check keeps us from writing to a stale host.
      if (!root.isConnected && root.ownerDocument?.defaultView) return;
      root.innerHTML = html;
    } catch {
      // Fall back to the plain `<pre><code>` shell — readable, not
      // pretty, matches the code-render package's own "unknown
      // language falls back to plain text" contract.
    }
  }

  override decorate(_editor: LexicalEditor, _config: EditorConfig): string {
    return this.__code;
  }

  override isInline(): boolean {
    return false;
  }

  override isKeyboardSelectable(): boolean {
    return true;
  }

  static override importJSON(
    serializedNode: SerializedCodeBlockNode,
  ): CodeBlockNode {
    return $createCodeBlockNode(
      serializedNode.code,
      serializedNode.language,
    ).updateFromJSON(serializedNode);
  }

  override updateFromJSON(
    serializedNode: LexicalUpdateJSON<SerializedCodeBlockNode>,
  ): this {
    return super.updateFromJSON(serializedNode);
  }

  override exportJSON(): SerializedCodeBlockNode {
    return {
      ...super.exportJSON(),
      type: CodeBlockNode.getType(),
      version: 1,
      code: this.__code,
      language: this.__language,
    };
  }

  override exportDOM(_editor: LexicalEditor): DOMExportOutput {
    const pre = document.createElement("pre");
    pre.setAttribute("data-vela-block", "code");
    if (this.__language) pre.setAttribute("data-language", this.__language);
    const code = document.createElement("code");
    code.textContent = this.__code;
    pre.appendChild(code);
    return { element: pre };
  }
}

export function $createCodeBlockNode(
  code = "",
  language: string | null = null,
): CodeBlockNode {
  return $applyNodeReplacement(new CodeBlockNode(code, language));
}

export function $isCodeBlockNode(
  node: LexicalNode | null | undefined,
): node is CodeBlockNode {
  return node instanceof CodeBlockNode;
}
