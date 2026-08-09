// Vela block registry — embed.
//
// A `DecoratorNode` for structured embeds — the "type X embed"
// shape called out in the plan doc (link unfurls, videos, PDFs).
// Attribute-driven: the block carries a `kind` discriminator + an
// arbitrary `attributes` bag (JSON-serializable). Downstream chrome
// picks the renderer based on `kind`.
//
// The three built-in kinds are:
//
//   - `link` — a link-unfurl card. `attributes.url` is required;
//     `attributes.title` / `attributes.description` /
//     `attributes.image` are optional.
//   - `video` — a video embed. `attributes.url` is required;
//     `attributes.provider` is optional (`youtube`, `vimeo`, etc).
//   - `pdf` — a PDF embed. `attributes.url` is required.
//
// Additional kinds are accepted verbatim — a caller extending Vela
// with a `poll` or `mention` embed drops the JSON on the block, and
// the block round-trips through serialization unchanged. The DOM
// rendering is deliberately minimal (a placeholder card with the
// kind + a data-attribute) so downstream framework wrappers can
// swap it out; the plan-doc's "editor DOM stays JS-side" constraint
// means the wrappers live outside this package.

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

export type EmbedKind = "link" | "video" | "pdf" | (string & {});

export type EmbedAttributes = Record<
  string,
  string | number | boolean | null | undefined
>;

export type SerializedEmbedNode = Spread<
  {
    kind: EmbedKind;
    attributes: EmbedAttributes;
  },
  SerializedLexicalNode
>;

export class EmbedNode extends DecoratorNode<EmbedAttributes> {
  /** @internal */ __kind: EmbedKind;
  /** @internal */ __attributes: EmbedAttributes;

  static override getType(): string {
    return "vela-embed";
  }

  static override clone(node: EmbedNode): EmbedNode {
    return new EmbedNode(node.__kind, { ...node.__attributes }, node.__key);
  }

  constructor(kind: EmbedKind, attributes: EmbedAttributes = {}, key?: NodeKey) {
    super(key);
    this.__kind = kind;
    this.__attributes = attributes;
  }

  getKind(): EmbedKind {
    return this.getLatest().__kind;
  }

  getAttributes(): EmbedAttributes {
    return { ...this.getLatest().__attributes };
  }

  setKind(kind: EmbedKind): this {
    const self = this.getWritable();
    self.__kind = kind;
    return self;
  }

  setAttributes(attributes: EmbedAttributes): this {
    const self = this.getWritable();
    self.__attributes = { ...attributes };
    return self;
  }

  override createDOM(_config: EditorConfig, _editor: LexicalEditor): HTMLElement {
    const root = document.createElement("div");
    root.setAttribute("data-vela-block", "embed");
    root.setAttribute("data-embed-kind", this.__kind);
    this._paint(root);
    return root;
  }

  override updateDOM(prev: this, dom: HTMLElement, _config: EditorConfig): boolean {
    if (prev.__kind === this.__kind && shallowEq(prev.__attributes, this.__attributes)) {
      return false;
    }
    dom.setAttribute("data-embed-kind", this.__kind);
    dom.innerHTML = "";
    this._paint(dom);
    return false;
  }

  private _paint(root: HTMLElement): void {
    for (const [k, v] of Object.entries(this.__attributes)) {
      if (v === undefined || v === null) continue;
      root.setAttribute(`data-attr-${k}`, String(v));
    }
    const label = document.createElement("span");
    label.className = "vela-embed-placeholder";
    label.textContent = this._placeholderText();
    root.appendChild(label);
  }

  private _placeholderText(): string {
    const url = this.__attributes["url"];
    switch (this.__kind) {
      case "link":
        return `Link embed${url ? `: ${url}` : ""}`;
      case "video":
        return `Video embed${url ? `: ${url}` : ""}`;
      case "pdf":
        return `PDF embed${url ? `: ${url}` : ""}`;
      default:
        return `${this.__kind} embed`;
    }
  }

  override decorate(_editor: LexicalEditor, _config: EditorConfig): EmbedAttributes {
    return this.getAttributes();
  }

  override isInline(): boolean {
    return false;
  }

  override isKeyboardSelectable(): boolean {
    return true;
  }

  static override importJSON(serializedNode: SerializedEmbedNode): EmbedNode {
    return $createEmbedNode(
      serializedNode.kind,
      serializedNode.attributes,
    ).updateFromJSON(serializedNode);
  }

  override updateFromJSON(
    serializedNode: LexicalUpdateJSON<SerializedEmbedNode>,
  ): this {
    return super.updateFromJSON(serializedNode);
  }

  override exportJSON(): SerializedEmbedNode {
    return {
      ...super.exportJSON(),
      type: EmbedNode.getType(),
      version: 1,
      kind: this.__kind,
      attributes: { ...this.__attributes },
    };
  }

  override exportDOM(_editor: LexicalEditor): DOMExportOutput {
    const root = document.createElement("div");
    root.setAttribute("data-vela-block", "embed");
    root.setAttribute("data-embed-kind", this.__kind);
    for (const [k, v] of Object.entries(this.__attributes)) {
      if (v === undefined || v === null) continue;
      root.setAttribute(`data-attr-${k}`, String(v));
    }
    return { element: root };
  }
}

export function $createEmbedNode(
  kind: EmbedKind,
  attributes: EmbedAttributes = {},
): EmbedNode {
  return $applyNodeReplacement(new EmbedNode(kind, attributes));
}

export function $isEmbedNode(
  node: LexicalNode | null | undefined,
): node is EmbedNode {
  return node instanceof EmbedNode;
}

function shallowEq(a: EmbedAttributes, b: EmbedAttributes): boolean {
  const ak = Object.keys(a);
  const bk = Object.keys(b);
  if (ak.length !== bk.length) return false;
  for (const k of ak) if (a[k] !== b[k]) return false;
  return true;
}
