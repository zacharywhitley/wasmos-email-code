// Vela block registry — image.
//
// A `DecoratorNode` that stores three things:
//
//   - A blob-store key (`blobKey`) — the persistent handle a
//     collaborator on another device dereferences via `wasmos:blob-store`
//     `get()`. Serialized on the Lexical `SerializedEditorState`
//     verbatim; safe to share.
//
//   - An optional caller-supplied alt text.
//
//   - An optional `initialDataUrl` — the caller's already-decoded
//     bytes as a `data:` URL, used for the FIRST paint (before the
//     blob-store `get()` promise resolves) and also used verbatim
//     if the ambient loader is null (offline / no-provider). See
//     plan-doc §"Design calls to make at landing time":
//     "attribute for the block, data URL for the initial paint."
//
// The image loader is an ambient hook (`setAmbientImageLoader`) so a
// caller wires it once at editor construction to the blob-store
// `get()` (or a wrapper that pins a base URL / auth cookie); every
// image block that mounts thereafter uses the same loader.
//
// The serialized state does NOT carry raw pixel bytes — carrying
// them would blow up the JSON payload proportionally to image size,
// which defeats the whole point of a blob-store reference. The
// `initialDataUrl` field is OPT-IN on construction and is stripped
// from serialization by default (see `SerializedImageNode` shape —
// only `blobKey` + `alt` + `width` + `height` cross the wire).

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

/**
 * Loader shape. Given a blob-store key, resolves to a URL suitable
 * for an `<img src="...">` — typically a `data:` URL or a
 * `URL.createObjectURL(blob)` object URL.
 *
 * Wire this once at editor construction to `@wasmos/blob-store`'s
 * `get()` (wrapped to produce a URL from the returned bytes).
 */
export type ImageLoader = (blobKey: string) => Promise<string>;

let ambientLoader: ImageLoader | null = null;

/**
 * Register the loader every `ImageNode` instance uses to hydrate
 * `<img src>` from a blob-store key. Passing `null` clears the
 * loader; blocks fall back to `initialDataUrl` if present, or an
 * empty `<img>` shell.
 */
export function setAmbientImageLoader(fn: ImageLoader | null): void {
  ambientLoader = fn;
}

/**
 * The currently-registered image loader.
 * @internal
 */
export function getAmbientImageLoader(): ImageLoader | null {
  return ambientLoader;
}

/**
 * Serialized shape for `ImageNode`. Deliberately does NOT include
 * `initialDataUrl` — the blob-store key is the persistent handle;
 * the initial-paint URL is a local hint.
 */
export type SerializedImageNode = Spread<
  {
    blobKey: string;
    alt: string;
    width: number | null;
    height: number | null;
  },
  SerializedLexicalNode
>;

export class ImageNode extends DecoratorNode<string> {
  /** @internal */ __blobKey: string;
  /** @internal */ __alt: string;
  /** @internal */ __width: number | null;
  /** @internal */ __height: number | null;
  /** @internal */ __initialDataUrl: string | null;

  static override getType(): string {
    return "vela-image";
  }

  static override clone(node: ImageNode): ImageNode {
    return new ImageNode(
      node.__blobKey,
      node.__alt,
      node.__width,
      node.__height,
      node.__initialDataUrl,
      node.__key,
    );
  }

  constructor(
    blobKey: string,
    alt = "",
    width: number | null = null,
    height: number | null = null,
    initialDataUrl: string | null = null,
    key?: NodeKey,
  ) {
    super(key);
    this.__blobKey = blobKey;
    this.__alt = alt;
    this.__width = width;
    this.__height = height;
    this.__initialDataUrl = initialDataUrl;
  }

  getBlobKey(): string {
    return this.getLatest().__blobKey;
  }

  getAlt(): string {
    return this.getLatest().__alt;
  }

  getDimensions(): { width: number | null; height: number | null } {
    const latest = this.getLatest();
    return { width: latest.__width, height: latest.__height };
  }

  setAlt(alt: string): this {
    const self = this.getWritable();
    self.__alt = alt;
    return self;
  }

  setDimensions(width: number | null, height: number | null): this {
    const self = this.getWritable();
    self.__width = width;
    self.__height = height;
    return self;
  }

  override createDOM(_config: EditorConfig, _editor: LexicalEditor): HTMLElement {
    const figure = document.createElement("figure");
    figure.setAttribute("data-vela-block", "image");
    figure.setAttribute("data-blob-key", this.__blobKey);
    const img = document.createElement("img");
    img.alt = this.__alt;
    if (this.__width) img.width = this.__width;
    if (this.__height) img.height = this.__height;
    // Per plan-doc design call: blob-store key as data attribute,
    // data URL for the initial paint.
    if (this.__initialDataUrl) img.src = this.__initialDataUrl;
    figure.appendChild(img);
    void this._paintFromLoader(figure);
    return figure;
  }

  override updateDOM(prev: this, dom: HTMLElement, _config: EditorConfig): boolean {
    const img = dom.querySelector("img");
    if (!img) return false;
    if (prev.__alt !== this.__alt) img.alt = this.__alt;
    if (prev.__width !== this.__width) {
      if (this.__width) img.width = this.__width;
      else img.removeAttribute("width");
    }
    if (prev.__height !== this.__height) {
      if (this.__height) img.height = this.__height;
      else img.removeAttribute("height");
    }
    if (prev.__blobKey !== this.__blobKey) {
      dom.setAttribute("data-blob-key", this.__blobKey);
      if (this.__initialDataUrl) img.src = this.__initialDataUrl;
      void this._paintFromLoader(dom);
    }
    return false;
  }

  private async _paintFromLoader(root: HTMLElement): Promise<void> {
    const loader = ambientLoader;
    if (!loader) return;
    try {
      const url = await loader(this.__blobKey);
      const img = root.querySelector("img");
      if (!img) return;
      img.src = url;
    } catch {
      // Leave initialDataUrl (or empty) in place — a broken image
      // paints an empty box; the alt text still surfaces via
      // accessibility tools.
    }
  }

  override decorate(_editor: LexicalEditor, _config: EditorConfig): string {
    return this.__blobKey;
  }

  override isInline(): boolean {
    return false;
  }

  override isKeyboardSelectable(): boolean {
    return true;
  }

  static override importJSON(serializedNode: SerializedImageNode): ImageNode {
    return $createImageNode({
      blobKey: serializedNode.blobKey,
      alt: serializedNode.alt,
      width: serializedNode.width,
      height: serializedNode.height,
    }).updateFromJSON(serializedNode);
  }

  override updateFromJSON(
    serializedNode: LexicalUpdateJSON<SerializedImageNode>,
  ): this {
    return super.updateFromJSON(serializedNode);
  }

  override exportJSON(): SerializedImageNode {
    return {
      ...super.exportJSON(),
      type: ImageNode.getType(),
      version: 1,
      blobKey: this.__blobKey,
      alt: this.__alt,
      width: this.__width,
      height: this.__height,
    };
  }

  override exportDOM(_editor: LexicalEditor): DOMExportOutput {
    const img = document.createElement("img");
    img.setAttribute("data-vela-block", "image");
    img.setAttribute("data-blob-key", this.__blobKey);
    if (this.__alt) img.alt = this.__alt;
    if (this.__initialDataUrl) img.src = this.__initialDataUrl;
    return { element: img };
  }
}

export interface CreateImageOptions {
  blobKey: string;
  alt?: string;
  width?: number | null;
  height?: number | null;
  initialDataUrl?: string | null;
}

export function $createImageNode(options: CreateImageOptions): ImageNode {
  return $applyNodeReplacement(
    new ImageNode(
      options.blobKey,
      options.alt ?? "",
      options.width ?? null,
      options.height ?? null,
      options.initialDataUrl ?? null,
    ),
  );
}

export function $isImageNode(
  node: LexicalNode | null | undefined,
): node is ImageNode {
  return node instanceof ImageNode;
}
