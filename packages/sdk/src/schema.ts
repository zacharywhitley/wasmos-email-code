// Per-WIT-type shape encoders/decoders for wasmos:ui/reactive-view.
//
// Each function converts between the JS-side typed shape (matching
// what `@wasmos/protocol` declares in browser-ui.d.mts) and the
// `ComponentValue` intermediate representation the codec serialises.
//
// Kept as hand-written functions per shape rather than a generic
// runtime type walker: the WIT surface is small, the generated types
// are static, and per-shape functions give exact TS inference for
// consumers without runtime reflection.

import type {
  Attribute,
  CommandResult,
  ElementNode,
  LeafValue,
  MountRequest,
  PatchOperation,
  PatchSet,
  PayloadField,
  PropertyValue,
  Subtree,
  TextNode,
  UiCommand,
  ViewError,
  ViewMetadata,
  ViewNode,
  ViewParameter,
  ViewSnapshot,
} from "@wasmos/protocol";

import type { ComponentValue } from "@wasmos/codec";

// -----------------------------------------------------------------
// Utility helpers
// -----------------------------------------------------------------

function s(val: string): ComponentValue {
  return { tag: "string", val };
}

function u64(val: bigint | number): ComponentValue {
  return { tag: "u64", val: typeof val === "bigint" ? val : BigInt(val) };
}

function optString(val: string | undefined): ComponentValue {
  return { tag: "option", value: val === undefined ? null : s(val) };
}

function optNodeId(val: string | undefined): ComponentValue {
  return { tag: "option", value: val === undefined ? null : s(val) };
}

function optVersion(val: bigint | undefined): ComponentValue {
  return { tag: "option", value: val === undefined ? null : u64(val) };
}

function requireRecord(
  v: ComponentValue,
  name: string,
): { name: string; value: ComponentValue }[] {
  if (v.tag !== "record") {
    throw new TypeError(`schema: expected record for ${name}, got ${v.tag}`);
  }
  return v.fields;
}

function lookup(
  fields: { name: string; value: ComponentValue }[],
  key: string,
): ComponentValue {
  for (const f of fields) if (f.name === key) return f.value;
  throw new Error(`schema: missing field '${key}'`);
}

function asString(v: ComponentValue): string {
  if (v.tag !== "string") throw new TypeError(`schema: expected string, got ${v.tag}`);
  return v.val;
}

function asU64(v: ComponentValue): bigint {
  if (v.tag !== "u64") throw new TypeError(`schema: expected u64, got ${v.tag}`);
  return v.val;
}

function asS64(v: ComponentValue): bigint {
  if (v.tag !== "s64") throw new TypeError(`schema: expected s64, got ${v.tag}`);
  return v.val;
}

function asF64(v: ComponentValue): number {
  if (v.tag !== "f64") throw new TypeError(`schema: expected f64, got ${v.tag}`);
  return v.val;
}

function asBool(v: ComponentValue): boolean {
  if (v.tag !== "bool") throw new TypeError(`schema: expected bool, got ${v.tag}`);
  return v.val;
}

function asList(v: ComponentValue): ComponentValue[] {
  if (v.tag !== "list") throw new TypeError(`schema: expected list, got ${v.tag}`);
  return v.items;
}

function asOption<T>(v: ComponentValue, inner: (c: ComponentValue) => T): T | undefined {
  if (v.tag !== "option") throw new TypeError(`schema: expected option, got ${v.tag}`);
  return v.value === null ? undefined : inner(v.value);
}

function asVariant(v: ComponentValue, name: string): {
  caseIndex: number;
  caseName: string;
  payload: ComponentValue | null;
} {
  if (v.tag !== "variant") {
    throw new TypeError(`schema: expected variant for ${name}, got ${v.tag}`);
  }
  return { caseIndex: v.caseIndex, caseName: v.caseName, payload: v.payload };
}

// -----------------------------------------------------------------
// leaf-value
// -----------------------------------------------------------------

const LEAF_VALUE_CASES = [
  "null-value",
  "boolean",
  "integer",
  "number",
  "text",
  "bytes",
] as const;

function encodeLeafValue(v: LeafValue): ComponentValue {
  switch (v.tag) {
    case "null-value":
      return { tag: "variant", caseIndex: 0, caseName: "null-value", payload: null };
    case "boolean":
      return {
        tag: "variant",
        caseIndex: 1,
        caseName: "boolean",
        payload: { tag: "bool", val: v.val },
      };
    case "integer":
      return {
        tag: "variant",
        caseIndex: 2,
        caseName: "integer",
        payload: { tag: "s64", val: BigInt(v.val) },
      };
    case "number":
      return {
        tag: "variant",
        caseIndex: 3,
        caseName: "number",
        payload: { tag: "f64", val: v.val },
      };
    case "text":
      return {
        tag: "variant",
        caseIndex: 4,
        caseName: "text",
        payload: s(v.val),
      };
    case "bytes": {
      const items: ComponentValue[] = Array.from(v.val).map((b) => ({
        tag: "u8" as const,
        val: b,
      }));
      return {
        tag: "variant",
        caseIndex: 5,
        caseName: "bytes",
        payload: { tag: "list", items },
      };
    }
  }
}

function decodeLeafValue(v: ComponentValue): LeafValue {
  const va = asVariant(v, "leaf-value");
  const name = LEAF_VALUE_CASES[va.caseIndex] ?? va.caseName;
  switch (name) {
    case "null-value":
      return { tag: "null-value" };
    case "boolean":
      return { tag: "boolean", val: asBool(va.payload!) };
    case "integer":
      return { tag: "integer", val: asS64(va.payload!) };
    case "number":
      return { tag: "number", val: asF64(va.payload!) };
    case "text":
      return { tag: "text", val: asString(va.payload!) };
    case "bytes": {
      const items = asList(va.payload!);
      const out = new Array(items.length);
      for (let i = 0; i < items.length; i++) {
        const iv = items[i];
        if (iv === undefined || iv.tag !== "u8") {
          throw new TypeError(`leaf-value bytes: element ${i} not u8`);
        }
        out[i] = iv.val;
      }
      return { tag: "bytes", val: out };
    }
    default:
      throw new RangeError(`leaf-value: unknown case '${name}'`);
  }
}

// -----------------------------------------------------------------
// property-value  (5-arm variant, scalar-only)
// -----------------------------------------------------------------

const PROPERTY_VALUE_CASES = [
  "null-value",
  "boolean",
  "integer",
  "number",
  "text",
] as const;

function decodePropertyValue(v: ComponentValue): PropertyValue {
  const va = asVariant(v, "property-value");
  const name = PROPERTY_VALUE_CASES[va.caseIndex] ?? va.caseName;
  switch (name) {
    case "null-value":
      return { tag: "null-value" };
    case "boolean":
      return { tag: "boolean", val: asBool(va.payload!) };
    case "integer":
      return { tag: "integer", val: asS64(va.payload!) };
    case "number":
      return { tag: "number", val: asF64(va.payload!) };
    case "text":
      return { tag: "text", val: asString(va.payload!) };
    default:
      throw new RangeError(`property-value: unknown case '${name}'`);
  }
}

// -----------------------------------------------------------------
// view-parameter, mount-request
// -----------------------------------------------------------------

function encodeViewParameter(p: ViewParameter): ComponentValue {
  return {
    tag: "record",
    fields: [
      { name: "name", value: s(p.name) },
      { name: "value", value: s(p.value) },
    ],
  };
}

export function encodeMountRequest(req: MountRequest): ComponentValue {
  return {
    tag: "record",
    fields: [
      { name: "component", value: s(req.component) },
      { name: "projection", value: s(req.projection) },
      {
        name: "parameters",
        value: {
          tag: "list",
          items: req.parameters.map(encodeViewParameter),
        },
      },
      { name: "continuation", value: optString(req.continuation) },
      { name: "instance-name", value: optString(req.instanceName) },
    ],
  };
}

// -----------------------------------------------------------------
// view-metadata, attribute, element-node, text-node, view-node,
// subtree, view-snapshot
// -----------------------------------------------------------------

export function decodeViewMetadata(v: ComponentValue): ViewMetadata {
  const f = requireRecord(v, "view-metadata");
  return {
    id: asString(lookup(f, "id")),
    applicationInstance: asString(lookup(f, "application-instance")),
    version: asU64(lookup(f, "version")),
    placement: asString(lookup(f, "placement")),
  };
}

function decodeAttribute(v: ComponentValue): Attribute {
  const f = requireRecord(v, "attribute");
  return {
    name: asString(lookup(f, "name")),
    value: asString(lookup(f, "value")),
  };
}

function decodeElementNode(v: ComponentValue): ElementNode {
  const f = requireRecord(v, "element-node");
  return {
    id: asString(lookup(f, "id")),
    namespace: asOption(lookup(f, "namespace"), asString),
    tag: asString(lookup(f, "tag")),
    attributes: asList(lookup(f, "attributes")).map(decodeAttribute),
    children: asList(lookup(f, "children")).map(asString),
  };
}

function decodeTextNode(v: ComponentValue): TextNode {
  const f = requireRecord(v, "text-node");
  return {
    id: asString(lookup(f, "id")),
    value: asString(lookup(f, "value")),
  };
}

const VIEW_NODE_CASES = ["element", "text"] as const;

function decodeViewNode(v: ComponentValue): ViewNode {
  const va = asVariant(v, "view-node");
  const name = VIEW_NODE_CASES[va.caseIndex] ?? va.caseName;
  switch (name) {
    case "element":
      return { tag: "element", val: decodeElementNode(va.payload!) };
    case "text":
      return { tag: "text", val: decodeTextNode(va.payload!) };
    default:
      throw new RangeError(`view-node: unknown case '${name}'`);
  }
}

function decodeSubtree(v: ComponentValue): Subtree {
  const f = requireRecord(v, "subtree");
  return {
    root: asString(lookup(f, "root")),
    nodes: asList(lookup(f, "nodes")).map(decodeViewNode),
  };
}

export function decodeViewSnapshot(v: ComponentValue): ViewSnapshot {
  const f = requireRecord(v, "view-snapshot");
  return {
    view: asString(lookup(f, "view")),
    version: asU64(lookup(f, "version")),
    tree: decodeSubtree(lookup(f, "tree")),
  };
}

// -----------------------------------------------------------------
// patch-operation + patch-set
// -----------------------------------------------------------------

const PATCH_OP_CASES = [
  "set-text",
  "set-attribute",
  "remove-attribute",
  "set-property",
  "insert-before",
  "append-child",
  "remove-node",
  "replace-node",
  "move-node",
  "set-class-token",
  "remove-class-token",
  "set-state-marker",
] as const;

function decodePatchOperation(v: ComponentValue): PatchOperation {
  const va = asVariant(v, "patch-operation");
  const name = PATCH_OP_CASES[va.caseIndex] ?? va.caseName;
  const p = va.payload!;
  switch (name) {
    case "set-text": {
      const f = requireRecord(p, "set-text-op");
      return {
        tag: "set-text",
        val: {
          node: asString(lookup(f, "node")),
          value: asString(lookup(f, "value")),
        },
      };
    }
    case "set-attribute": {
      const f = requireRecord(p, "set-attribute-op");
      return {
        tag: "set-attribute",
        val: {
          node: asString(lookup(f, "node")),
          attribute: asString(lookup(f, "attribute")),
          value: asString(lookup(f, "value")),
        },
      };
    }
    case "remove-attribute": {
      const f = requireRecord(p, "remove-attribute-op");
      return {
        tag: "remove-attribute",
        val: {
          node: asString(lookup(f, "node")),
          attribute: asString(lookup(f, "attribute")),
        },
      };
    }
    case "set-property": {
      const f = requireRecord(p, "set-property-op");
      return {
        tag: "set-property",
        val: {
          node: asString(lookup(f, "node")),
          property: asString(lookup(f, "property")),
          value: decodePropertyValue(lookup(f, "value")),
        },
      };
    }
    case "insert-before": {
      const f = requireRecord(p, "insert-before-op");
      return {
        tag: "insert-before",
        val: {
          parent: asString(lookup(f, "parent")),
          insert: decodeSubtree(lookup(f, "insert")),
          before: asOption(lookup(f, "before"), asString),
        },
      };
    }
    case "append-child": {
      const f = requireRecord(p, "append-child-op");
      return {
        tag: "append-child",
        val: {
          parent: asString(lookup(f, "parent")),
          insert: decodeSubtree(lookup(f, "insert")),
        },
      };
    }
    case "remove-node": {
      const f = requireRecord(p, "remove-node-op");
      return { tag: "remove-node", val: { node: asString(lookup(f, "node")) } };
    }
    case "replace-node": {
      const f = requireRecord(p, "replace-node-op");
      return {
        tag: "replace-node",
        val: {
          old: asString(lookup(f, "old")),
          replace: decodeSubtree(lookup(f, "replace")),
        },
      };
    }
    case "move-node": {
      const f = requireRecord(p, "move-node-op");
      return {
        tag: "move-node",
        val: {
          node: asString(lookup(f, "node")),
          parent: asString(lookup(f, "parent")),
          before: asOption(lookup(f, "before"), asString),
        },
      };
    }
    case "set-class-token": {
      const f = requireRecord(p, "set-class-token-op");
      return {
        tag: "set-class-token",
        val: {
          node: asString(lookup(f, "node")),
          token: asString(lookup(f, "token")),
        },
      };
    }
    case "remove-class-token": {
      const f = requireRecord(p, "remove-class-token-op");
      return {
        tag: "remove-class-token",
        val: {
          node: asString(lookup(f, "node")),
          token: asString(lookup(f, "token")),
        },
      };
    }
    case "set-state-marker": {
      const f = requireRecord(p, "set-state-marker-op");
      return {
        tag: "set-state-marker",
        val: {
          marker: asString(lookup(f, "marker")),
          present: asBool(lookup(f, "present")),
        },
      };
    }
    default:
      throw new RangeError(`patch-operation: unknown case '${name}'`);
  }
}

export function decodePatchSet(v: ComponentValue): PatchSet {
  const f = requireRecord(v, "patch-set");
  return {
    view: asString(lookup(f, "view")),
    fromVersion: asU64(lookup(f, "from-version")),
    toVersion: asU64(lookup(f, "to-version")),
    operations: asList(lookup(f, "operations")).map(decodePatchOperation),
  };
}

// -----------------------------------------------------------------
// ui-command + command-result
// -----------------------------------------------------------------

function encodePayloadField(pf: PayloadField): ComponentValue {
  return {
    tag: "record",
    fields: [
      { name: "name", value: s(pf.name) },
      { name: "value", value: encodeLeafValue(pf.value) },
    ],
  };
}

export function encodeUiCommand(cmd: UiCommand): ComponentValue {
  return {
    tag: "record",
    fields: [
      { name: "view", value: s(cmd.view) },
      { name: "name", value: s(cmd.name) },
      { name: "target", value: optNodeId(cmd.target) },
      {
        name: "payload",
        value: { tag: "list", items: cmd.payload.map(encodePayloadField) },
      },
      { name: "expected-version", value: optVersion(cmd.expectedVersion) },
      { name: "idempotency-key", value: s(cmd.idempotencyKey) },
    ],
  };
}

const COMMAND_RESULT_CASES = ["accepted", "rejected", "conflict"] as const;

export function decodeCommandResult(v: ComponentValue): CommandResult {
  const va = asVariant(v, "command-result");
  const name = COMMAND_RESULT_CASES[va.caseIndex] ?? va.caseName;
  switch (name) {
    case "accepted": {
      const f = requireRecord(va.payload!, "command-accepted-result");
      return {
        tag: "accepted",
        val: { commandId: asString(lookup(f, "command-id")) },
      };
    }
    case "rejected": {
      const f = requireRecord(va.payload!, "command-rejected-result");
      return {
        tag: "rejected",
        val: {
          code: asString(lookup(f, "code")),
          message: asString(lookup(f, "message")),
        },
      };
    }
    case "conflict":
      return { tag: "conflict", val: asU64(va.payload!) };
    default:
      throw new RangeError(`command-result: unknown case '${name}'`);
  }
}

// -----------------------------------------------------------------
// view-error
// -----------------------------------------------------------------

const VIEW_ERROR_CASES = [
  "component-not-found",
  "projection-not-found",
  "invalid-parameter",
  "invalid-continuation",
  "patch-gap",
  "authority-denied",
  "detached",
  "internal",
] as const;

export function decodeViewError(v: ComponentValue): ViewError {
  const va = asVariant(v, "view-error");
  const name = VIEW_ERROR_CASES[va.caseIndex] ?? va.caseName;
  switch (name) {
    case "component-not-found":
    case "projection-not-found":
    case "invalid-parameter":
    case "invalid-continuation":
    case "authority-denied":
    case "internal":
      return { tag: name, val: asString(va.payload!) };
    case "patch-gap": {
      const f = requireRecord(va.payload!, "patch-gap-info");
      return {
        tag: "patch-gap",
        val: { have: asU64(lookup(f, "have")), next: asU64(lookup(f, "next")) },
      };
    }
    case "detached":
      return { tag: "detached" };
    default:
      throw new RangeError(`view-error: unknown case '${name}'`);
  }
}

// -----------------------------------------------------------------
// mount return: result<view-session (own), view-error>
// -----------------------------------------------------------------

/**
 * Decoded mount return — either an owned view-session handle (u32) or a
 * decoded ViewError. Callers wrap the handle in a `ViewConnection`.
 */
export type MountReturn =
  | { ok: true; handle: number }
  | { ok: false; error: ViewError };

export function decodeMountReturn(v: ComponentValue): MountReturn {
  if (v.tag !== "result") {
    throw new TypeError(`mount return: expected result, got ${v.tag}`);
  }
  if (v.ok) {
    const p = v.payload;
    if (p === null || p.tag !== "own") {
      throw new TypeError(
        `mount return ok payload expected own<view-session>, got ${p?.tag ?? "null"}`,
      );
    }
    return { ok: true, handle: p.handle };
  }
  return { ok: false, error: decodeViewError(v.payload!) };
}

/**
 * Encode a `borrow<view-session>` argument. Every method on the
 * resource takes one as its first argument.
 */
export function borrowSession(handle: number): ComponentValue {
  return { tag: "borrow", handle };
}
