// Vela block registry — horizontal divider.
//
// A `DecoratorNode` that renders an `<hr>`. Lexical's react-side
// ecosystem ships a similar `HorizontalRuleNode`; this is the
// vanilla equivalent — the plan doc's note was "the ecosystem has
// one available" — we roll our own so the vanilla `@vela/rich-text`
// package has zero React dependency.

import type {
  DOMExportOutput,
  EditorConfig,
  LexicalEditor,
  LexicalNode,
  NodeKey,
  SerializedLexicalNode,
} from "lexical";
import { $applyNodeReplacement, DecoratorNode } from "lexical";

export type SerializedHorizontalRuleNode = SerializedLexicalNode;

export class HorizontalRuleNode extends DecoratorNode<null> {
  static override getType(): string {
    return "vela-horizontal-rule";
  }

  static override clone(node: HorizontalRuleNode): HorizontalRuleNode {
    return new HorizontalRuleNode(node.__key);
  }

  constructor(key?: NodeKey) {
    super(key);
  }

  override createDOM(_config: EditorConfig, _editor: LexicalEditor): HTMLElement {
    const el = document.createElement("hr");
    el.setAttribute("data-vela-block", "horizontal-rule");
    return el;
  }

  override updateDOM(): boolean {
    return false;
  }

  override decorate(): null {
    return null;
  }

  override isInline(): boolean {
    return false;
  }

  override isKeyboardSelectable(): boolean {
    return true;
  }

  static override importJSON(): HorizontalRuleNode {
    return $createHorizontalRuleNode();
  }

  override exportJSON(): SerializedHorizontalRuleNode {
    return {
      type: HorizontalRuleNode.getType(),
      version: 1,
    };
  }

  override exportDOM(_editor: LexicalEditor): DOMExportOutput {
    const el = document.createElement("hr");
    el.setAttribute("data-vela-block", "horizontal-rule");
    return { element: el };
  }
}

export function $createHorizontalRuleNode(): HorizontalRuleNode {
  return $applyNodeReplacement(new HorizontalRuleNode());
}

export function $isHorizontalRuleNode(
  node: LexicalNode | null | undefined,
): node is HorizontalRuleNode {
  return node instanceof HorizontalRuleNode;
}
