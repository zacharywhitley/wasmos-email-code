// Bidirectional node cache: node-id → DOM node and DOM node → node-id.
// The forward map is authoritative (patch ops use it); the reverse map is
// needed only for evicting cached entries when a subtree is removed or
// replaced. A WeakMap keeps the reverse map from pinning removed nodes
// after eviction cascades through descendants.

import type { NodeId } from "@wasmos/protocol";

export class NodeCache {
  readonly #byId: Map<NodeId, Element | Text> = new Map();
  readonly #byNode: WeakMap<Node, NodeId> = new WeakMap();

  set(id: NodeId, node: Element | Text): void {
    this.#byId.set(id, node);
    this.#byNode.set(node, id);
  }

  get(id: NodeId): Element | Text | undefined {
    return this.#byId.get(id);
  }

  has(id: NodeId): boolean {
    return this.#byId.has(id);
  }

  idFor(node: Node): NodeId | undefined {
    return this.#byNode.get(node);
  }

  /// Walk `root`'s DOM subtree (inclusive), evict every cached entry
  /// whose DOM node lies inside it. Returns the ids that were evicted —
  /// useful for audit and for the patcher's poison-diagnostics.
  evictSubtree(root: Element | Text): NodeId[] {
    const evicted: NodeId[] = [];
    this.#evictRec(root, evicted);
    return evicted;
  }

  merge(other: Map<NodeId, Element | Text>): void {
    for (const [id, node] of other) this.set(id, node);
  }

  clear(): void {
    this.#byId.clear();
    // WeakMap entries fall off as nodes go unreferenced; no explicit
    // clear needed (and it lacks a clear() method anyway).
  }

  #evictRec(node: Node, out: NodeId[]): void {
    const id = this.#byNode.get(node);
    if (id !== undefined) {
      this.#byId.delete(id);
      this.#byNode.delete(node);
      out.push(id);
    }
    for (const child of Array.from(node.childNodes)) {
      this.#evictRec(child, out);
    }
  }
}
