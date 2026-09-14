// Vela block registry — callout.
//
// A Notion-style aside: an `ElementNode` container that holds
// paragraphs / lists / other block children, tagged with an icon +
// a color role. The `colorRole` is a `@vela/styling` role slot (per
// D-011) — `info` / `warning` / `error` / `success` are the four
// built-in shapes; a caller may pass any string and the downstream
// theme owns the CSS-var mapping.
//
// Icon is a short string (usually an emoji or a small text label);
// the DOM renders it in a `<span class="vela-callout-icon">` chip
// so the styling layer paints the surrounding container.

import type {
  DOMExportOutput,
  EditorConfig,
  LexicalEditor,
  LexicalUpdateJSON,
  NodeKey,
  SerializedElementNode,
  Spread,
} from "lexical";
import type { LexicalNode } from "lexical";
import { $applyNodeReplacement, ElementNode } from "lexical";

export type CalloutColorRole =
  | "info"
  | "warning"
  | "error"
  | "success"
  | (string & {});

export type SerializedCalloutNode = Spread<
  {
    icon: string;
    colorRole: CalloutColorRole;
  },
  SerializedElementNode
>;

export class CalloutNode extends ElementNode {
  /** @internal */ __icon: string;
  /** @internal */ __colorRole: CalloutColorRole;

  static override getType(): string {
    return "vela-callout";
  }

  static override clone(node: CalloutNode): CalloutNode {
    return new CalloutNode(node.__icon, node.__colorRole, node.__key);
  }

  constructor(
    icon = "",
    colorRole: CalloutColorRole = "info",
    key?: NodeKey,
  ) {
    super(key);
    this.__icon = icon;
    this.__colorRole = colorRole;
  }

  getIcon(): string {
    return this.getLatest().__icon;
  }

  setIcon(icon: string): this {
    const self = this.getWritable();
    self.__icon = icon;
    return self;
  }

  getColorRole(): CalloutColorRole {
    return this.getLatest().__colorRole;
  }

  setColorRole(role: CalloutColorRole): this {
    const self = this.getWritable();
    self.__colorRole = role;
    return self;
  }

  override createDOM(config: EditorConfig): HTMLElement {
    const el = document.createElement("aside");
    el.setAttribute("data-vela-block", "callout");
    el.setAttribute("data-color-role", this.__colorRole);
    const calloutClass = (config.theme as Record<string, unknown>)["callout"];
    el.className =
      typeof calloutClass === "string" ? calloutClass : "vela-rich-text-callout";
    // The icon lives in a synthetic chip that Lexical does NOT
    // reconcile as a child (children flow into `.callout-body`
    // below); we use ElementDOMSlot semantics by returning the
    // container and letting Lexical own it — the icon span is
    // added on updateDOM.
    if (this.__icon) {
      const icon = document.createElement("span");
      icon.className = "vela-callout-icon";
      icon.setAttribute("data-vela-slot", "icon");
      icon.textContent = this.__icon;
      el.appendChild(icon);
    }
    return el;
  }

  override updateDOM(prev: this, dom: HTMLElement, _config: EditorConfig): boolean {
    if (prev.__colorRole !== this.__colorRole) {
      dom.setAttribute("data-color-role", this.__colorRole);
    }
    if (prev.__icon !== this.__icon) {
      const existing = dom.querySelector<HTMLElement>(
        '[data-vela-slot="icon"]',
      );
      if (existing) existing.remove();
      if (this.__icon) {
        const icon = document.createElement("span");
        icon.className = "vela-callout-icon";
        icon.setAttribute("data-vela-slot", "icon");
        icon.textContent = this.__icon;
        dom.insertBefore(icon, dom.firstChild);
      }
    }
    return false;
  }

  static override importJSON(
    serializedNode: SerializedCalloutNode,
  ): CalloutNode {
    return $createCalloutNode({
      icon: serializedNode.icon,
      colorRole: serializedNode.colorRole,
    }).updateFromJSON(serializedNode);
  }

  override updateFromJSON(
    serializedNode: LexicalUpdateJSON<SerializedCalloutNode>,
  ): this {
    return super.updateFromJSON(serializedNode);
  }

  override exportJSON(): SerializedCalloutNode {
    return {
      ...super.exportJSON(),
      type: CalloutNode.getType(),
      version: 1,
      icon: this.__icon,
      colorRole: this.__colorRole,
    };
  }

  override exportDOM(_editor: LexicalEditor): DOMExportOutput {
    const el = document.createElement("aside");
    el.setAttribute("data-vela-block", "callout");
    el.setAttribute("data-color-role", this.__colorRole);
    if (this.__icon) {
      const icon = document.createElement("span");
      icon.className = "vela-callout-icon";
      icon.textContent = this.__icon;
      el.appendChild(icon);
    }
    return { element: el };
  }

  override isShadowRoot(): boolean {
    return false;
  }

  override canBeEmpty(): boolean {
    return true;
  }
}

export interface CreateCalloutOptions {
  icon?: string;
  colorRole?: CalloutColorRole;
}

export function $createCalloutNode(
  options: CreateCalloutOptions = {},
): CalloutNode {
  return $applyNodeReplacement(
    new CalloutNode(options.icon ?? "", options.colorRole ?? "info"),
  );
}

export function $isCalloutNode(
  node: LexicalNode | null | undefined,
): node is CalloutNode {
  return node instanceof CalloutNode;
}
