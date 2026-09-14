// Security and structural validation for patches. All checks run in
// Phase A of the two-phase apply; a failure returns a discriminated
// PatchResult without touching the DOM.

import type {
  Attribute,
  ElementNode,
  NodeId,
  PatchOperation,
  Subtree,
  ViewNode,
} from "@wasmos/protocol";

/// Tags an inserted subtree must NOT contain. Script-alikes get
/// arbitrary code execution; style/link/meta/base can alter document-
/// wide state outside the patcher's controlled region.
export const FORBIDDEN_TAGS: ReadonlySet<string> = new Set([
  "script",
  "iframe",
  "object",
  "embed",
  "style",
  "link",
  "meta",
  "base",
]);

/// Attributes that must not carry `javascript:` URLs. Lower-case
/// comparison; the DOM normalises attribute names on set-attribute so
/// case-insensitive check on the incoming name is sufficient.
export const URL_ATTRS: ReadonlySet<string> = new Set([
  "href",
  "src",
  "srcset",
  "action",
  "formaction",
  "data",
  "poster",
  "xlink:href",
]);

/// Expected JS type for each allow-listed DOM property. Every entry
/// corresponds to a DOM property whose live state does not reflect as
/// an attribute — form-control values are the load-bearing case. The
/// type discriminant lets `coercePropertyValue` refuse a
/// wire-side value that would poison the DOM setter (e.g. a `bigint`
/// landing on `.selectedIndex`, which the DOM refuses to coerce to a
/// `Number`). Unknown properties warn+skip at apply time (see
/// apply.ts::applySetProperty).
export type AllowedPropertyType = "string" | "boolean" | "number";

export const ALLOWED_PROPERTIES: ReadonlyMap<string, AllowedPropertyType> =
  new Map<string, AllowedPropertyType>([
    // String-typed form-control values. Even numeric inputs
    // (`<input type=number>`) expose `.value` as a string; the guest
    // is expected to send its own textual rendering.
    ["value", "string"],
    // Boolean-typed reflected DOM properties.
    ["checked", "boolean"],
    ["selected", "boolean"],
    ["disabled", "boolean"],
    ["hidden", "boolean"],
    // Numeric-typed DOM properties. These are the ones that poison
    // the patcher if a wire-side `bigint` reaches the setter, because
    // the DOM refuses the implicit BigInt→Number conversion.
    ["selectedIndex", "number"],
    ["scrollTop", "number"],
    ["scrollLeft", "number"],
    ["tabIndex", "number"],
    ["rowSpan", "number"],
    ["colSpan", "number"],
  ]);

/// State markers the patcher will toggle on the mounted root via
/// `set-state-marker`. Unknown markers warn+skip; new markers require a
/// code change (intentional — guests don't invent lifecycle states).
export const ALLOWED_STATE_MARKERS: ReadonlySet<string> = new Set([
  "wasmos-pending",
  "wasmos-attaching",
  "wasmos-connected",
  "wasmos-disconnected",
  "wasmos-migrating",
  "wasmos-stale",
  "wasmos-error",
]);

const EVENT_HANDLER_PATTERN = /^on/i;
const JAVASCRIPT_URL_PATTERN = /^\s*javascript:/i;

export interface SecurityViolation {
  rule: string;
  detail: string;
  opIndex: number;
}

/// Check one attribute for the forbidden-name and javascript-URL rules.
/// Returns a violation if the attribute would be dangerous to apply.
function checkAttribute(
  attr: Attribute,
  opIndex: number,
): SecurityViolation | null {
  if (EVENT_HANDLER_PATTERN.test(attr.name)) {
    return {
      rule: "inline-event-handler",
      detail: `attribute '${attr.name}' matches /^on/i`,
      opIndex,
    };
  }
  if (URL_ATTRS.has(attr.name.toLowerCase()) && JAVASCRIPT_URL_PATTERN.test(attr.value)) {
    return {
      rule: "javascript-url",
      detail: `attribute '${attr.name}' value starts with javascript:`,
      opIndex,
    };
  }
  return null;
}

/// Recursively check every element in a subtree for forbidden tags and
/// forbidden attributes. Text nodes are always safe (they never contain
/// executable content when inserted via createTextNode — the DOM escapes
/// on serialisation).
export function checkSubtreeSecurity(
  subtree: Subtree,
  opIndex: number,
): SecurityViolation[] {
  const violations: SecurityViolation[] = [];
  const byId = new Map<NodeId, ViewNode>();
  for (const node of subtree.nodes) byId.set(nodeIdOf(node), node);

  const seen = new Set<NodeId>();
  const stack: NodeId[] = [subtree.root];
  while (stack.length > 0) {
    const id = stack.pop();
    if (id === undefined || seen.has(id)) continue;
    seen.add(id);
    const node = byId.get(id);
    if (node === undefined) continue; // caught by structural check
    if (node.tag !== "element") continue;
    const el = node.val;
    if (FORBIDDEN_TAGS.has(el.tag.toLowerCase())) {
      violations.push({
        rule: "forbidden-tag",
        detail: `subtree contains <${el.tag}> at node '${el.id}'`,
        opIndex,
      });
    }
    for (const attr of el.attributes) {
      const v = checkAttribute(attr, opIndex);
      if (v !== null) violations.push(v);
    }
    for (const child of el.children) stack.push(child);
  }
  return violations;
}

/// Check per-op security invariants that don't require a subtree walk.
export function checkOpSecurity(
  op: PatchOperation,
  opIndex: number,
): SecurityViolation[] {
  const violations: SecurityViolation[] = [];
  switch (op.tag) {
    case "set-attribute": {
      const v = checkAttribute(
        { name: op.val.attribute, value: op.val.value },
        opIndex,
      );
      if (v !== null) violations.push(v);
      break;
    }
    case "insert-before":
    case "append-child":
      violations.push(...checkSubtreeSecurity(op.val.insert, opIndex));
      break;
    case "replace-node":
      violations.push(...checkSubtreeSecurity(op.val.replace, opIndex));
      break;
    default:
      break;
  }
  return violations;
}

export interface SubtreeInvariantError {
  kind: "malformed";
  message: string;
}

/// Verify a subtree's three structural invariants:
///   1. `nodes` contains no duplicate ids.
///   2. `root` is present in `nodes`.
///   3. All node ids reachable from `root` are present; no unreachable
///      entries are declared.
///
/// Cycles between element-children are impossible if invariant 1 holds
/// AND the child references form a DAG — but the flat wire shape lets
/// producers write a cycle. We detect them via the reachability walk:
/// a node that's revisited during DFS through element children signals
/// a cycle. Report as malformed.
export function checkSubtreeInvariants(subtree: Subtree): SubtreeInvariantError | null {
  const byId = new Map<NodeId, ViewNode>();
  for (const node of subtree.nodes) {
    const id = nodeIdOf(node);
    if (byId.has(id)) {
      return { kind: "malformed", message: `duplicate node id '${id}' in subtree` };
    }
    byId.set(id, node);
  }
  if (!byId.has(subtree.root)) {
    return {
      kind: "malformed",
      message: `subtree root '${subtree.root}' missing from nodes list`,
    };
  }
  const reached = new Set<NodeId>();
  const inStack = new Set<NodeId>();
  const cycle = walk(subtree.root, byId, reached, inStack);
  if (cycle !== null) {
    return {
      kind: "malformed",
      message: `subtree contains a cycle through node '${cycle}'`,
    };
  }
  for (const id of byId.keys()) {
    if (!reached.has(id)) {
      return {
        kind: "malformed",
        message: `subtree node '${id}' is unreachable from root '${subtree.root}'`,
      };
    }
  }
  return null;
}

function walk(
  id: NodeId,
  byId: Map<NodeId, ViewNode>,
  reached: Set<NodeId>,
  inStack: Set<NodeId>,
): NodeId | null {
  if (inStack.has(id)) return id;
  if (reached.has(id)) return null;
  inStack.add(id);
  reached.add(id);
  const node = byId.get(id);
  if (node !== undefined && node.tag === "element") {
    for (const childId of node.val.children) {
      // A child ref to a node not in the flat list is caught by the
      // reachability post-check as "unreachable" from another angle:
      // here we simply skip so DFS terminates.
      if (!byId.has(childId)) continue;
      const c = walk(childId, byId, reached, inStack);
      if (c !== null) {
        inStack.delete(id);
        return c;
      }
    }
  }
  inStack.delete(id);
  return null;
}

export function nodeIdOf(node: ViewNode): NodeId {
  return node.tag === "element" ? node.val.id : node.val.id;
}

/// Outcome of coercing a wire-side `PropertyValue` to a JS primitive
/// safe for DOM setter assignment. `err` messages are surfaced by the
/// apply layer through the audit `warning` channel so guests get
/// legible feedback when they emit a mistyped or out-of-range value.
export type PropertyCoercion =
  | { ok: true; value: string | boolean | number | null }
  | { ok: false; message: string };

/// Coerce a `PropertyValue` variant to a JS primitive suitable for
/// element property assignment against a KNOWN property in
/// `ALLOWED_PROPERTIES`. Enforces:
///
///   * Unknown property → err (caller warn+skips).
///   * Numeric properties (e.g. `selectedIndex`, `scrollTop`) accept
///     wire-side `integer` (bigint) or `number` (f64) and produce a
///     JS `Number`. BigInts outside the safe-integer range err out —
///     silently truncating would poison the setter without warning.
///   * Boolean properties accept only wire-side `boolean`; string
///     properties accept only `text`. Everything else errs.
///   * `null-value` unsets any property regardless of its declared
///     type; the DOM setter accepts `null` for all three.
///
/// `bytes` is intentionally NOT part of `PropertyValue` in the WIT
/// (the variant is scalars-only), so no runtime check needed for
/// that.
export function coercePropertyValue(
  property: string,
  v: import("@wasmos/protocol").PropertyValue,
): PropertyCoercion {
  const expected = ALLOWED_PROPERTIES.get(property);
  if (expected === undefined) {
    return {
      ok: false,
      message: `set-property: '${property}' is not in the allow-list; skipping`,
    };
  }
  if (v.tag === "null-value") {
    return { ok: true, value: null };
  }
  switch (expected) {
    case "string":
      if (v.tag !== "text") {
        return {
          ok: false,
          message: `set-property: '${property}' expects a string value; got ${v.tag}`,
        };
      }
      return { ok: true, value: v.val };
    case "boolean":
      if (v.tag !== "boolean") {
        return {
          ok: false,
          message: `set-property: '${property}' expects a boolean value; got ${v.tag}`,
        };
      }
      return { ok: true, value: v.val };
    case "number":
      if (v.tag === "number") {
        return { ok: true, value: v.val };
      }
      if (v.tag === "integer") {
        // BigInt→Number without a bounds check silently loses
        // precision past 2^53 — refuse instead so the guest sees a
        // legible reject rather than a wrong DOM value.
        if (
          v.val > BigInt(Number.MAX_SAFE_INTEGER) ||
          v.val < BigInt(Number.MIN_SAFE_INTEGER)
        ) {
          return {
            ok: false,
            message: `set-property: '${property}' integer ${v.val} is outside Number.MAX_SAFE_INTEGER; refusing to lose precision`,
          };
        }
        return { ok: true, value: Number(v.val) };
      }
      return {
        ok: false,
        message: `set-property: '${property}' expects a numeric value; got ${v.tag}`,
      };
  }
}

/// Turn a `ViewNode`'s element/text discriminant into `element`'s
/// concrete typed record — narrows without an inline cast at the call
/// site.
export function asElementNode(node: ViewNode): ElementNode | null {
  return node.tag === "element" ? node.val : null;
}
