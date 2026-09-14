// Build detached DOM subtrees from the flat `Subtree` wire shape.
// Called from Phase A (initial mount + subtree-carrying patch ops).
// Every element/text created is entered into a per-build cache so
// Phase B can splice the subtree into the DOM and merge the cache
// entries into the patcher's main cache atomically.

import type { NodeId, Subtree, ViewNode } from "@wasmos/protocol";
import { nodeIdOf } from "./validate.js";

export interface BuiltSubtree {
  root: Element | Text;
  cache: Map<NodeId, Element | Text>;
}

/// Build a detached DOM subtree from `subtree`. Caller MUST have
/// already validated the subtree's structural invariants (via
/// `checkSubtreeInvariants`) and security (via `checkSubtreeSecurity`);
/// this function assumes the shape is well-formed and only fails on
/// obviously malformed input (missing child ref, duplicate id in a
/// nodes list we hadn't validated). Errors surface as thrown
/// `BuildError`s which callers catch and translate to `PatchResult`.
export function buildSubtree(subtree: Subtree): BuiltSubtree {
  const byId = new Map<NodeId, ViewNode>();
  for (const node of subtree.nodes) byId.set(nodeIdOf(node), node);
  const cache = new Map<NodeId, Element | Text>();
  const rootId = subtree.root;
  const root = buildOne(rootId, byId, cache);
  return { root, cache };
}

export class BuildError extends Error {
  readonly reason: string;
  constructor(reason: string) {
    super(reason);
    this.name = "BuildError";
    this.reason = reason;
  }
}

function buildOne(
  id: NodeId,
  byId: Map<NodeId, ViewNode>,
  cache: Map<NodeId, Element | Text>,
): Element | Text {
  const node = byId.get(id);
  if (node === undefined) {
    throw new BuildError(`missing node '${id}' in subtree`);
  }
  if (node.tag === "text") {
    const t = document.createTextNode(node.val.value);
    cache.set(id, t);
    return t;
  }
  const en = node.val;
  const el =
    en.namespace !== undefined
      ? document.createElementNS(en.namespace, en.tag)
      : document.createElement(en.tag);
  for (const a of en.attributes) {
    el.setAttribute(a.name, a.value);
  }
  cache.set(id, el);
  for (const childId of en.children) {
    el.appendChild(buildOne(childId, byId, cache));
  }
  return el;
}
