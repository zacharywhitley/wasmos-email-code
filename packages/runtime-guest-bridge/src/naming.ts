/**
 * WIT-name conversion helpers. The runtime-guest emitter emits JS
 * function names as lowerCamelCase (matching wit-js-bindgen's
 * `safe_ident` — kebab-case WIT names go through `heck`'s
 * `to_lower_camel_case`). The wasi-polyfill plugin instances, by
 * contrast, expose their functions with the raw kebab-case WIT names
 * that the canonical-ABI import shape uses (`get-environment`,
 * `[method]descriptor.read-via-stream`, `[resource-drop]descriptor`).
 *
 * This module bridges the two by mirroring the exact character-level
 * transform `heck::ToLowerCamelCase` performs. We avoid depending on
 * a JS `heck` port; the WIT identifier grammar (ASCII kebab-case with
 * WIT's reserved prefix words `[method]`, `[resource-drop]`,
 * `[resource-new]`, `[static]`) is narrow enough that a small
 * targeted implementation is safer than a general-purpose one.
 */

const JS_RESERVED = new Set<string>([
  // Mirrors the JS_RESERVED list in wit-js-bindgen's `src/names.rs`.
  "break", "case", "catch", "class", "const", "continue", "debugger", "default",
  "delete", "do", "else", "enum", "export", "extends", "false", "finally", "for",
  "function", "if", "import", "in", "instanceof", "new", "null", "return",
  "super", "switch", "this", "throw", "true", "try", "typeof", "var", "void",
  "while", "with", "yield", "let", "static", "await", "async", "implements",
  "interface", "package", "private", "protected", "public",
  // Strict-mode reserved / illegal as formal parameters or assignment targets.
  "arguments", "eval",
]);

/**
 * Convert a plain kebab-case (or already-camel) identifier to
 * lowerCamelCase per `heck::ToLowerCamelCase`.
 *
 * Whole-word lowercase; word breaks on `-`, `_`, or upper→lower ASCII
 * transitions; the first character of every word after the first is
 * upper-cased; unicode is not normalized (WIT identifiers are ASCII).
 */
export function toLowerCamel(name: string): string {
  const words = splitWords(name);
  if (words.length === 0) return "";
  let out = words[0]!.toLowerCase();
  for (let i = 1; i < words.length; i++) {
    const w = words[i]!;
    out += w[0]!.toUpperCase() + w.slice(1).toLowerCase();
  }
  return out;
}

function splitWords(name: string): string[] {
  const words: string[] = [];
  let current = "";
  let prevWasLower = false;
  for (let i = 0; i < name.length; i++) {
    const ch = name[i]!;
    if (ch === "-" || ch === "_") {
      if (current) {
        words.push(current);
        current = "";
      }
      prevWasLower = false;
      continue;
    }
    const isUpper = ch >= "A" && ch <= "Z";
    const isLower = ch >= "a" && ch <= "z";
    if (isUpper && prevWasLower && current) {
      words.push(current);
      current = "";
    }
    current += ch;
    prevWasLower = isLower;
  }
  if (current) words.push(current);
  return words;
}

/**
 * Apply `safe_ident` — lowerCamelCase with a trailing underscore when
 * the result collides with a JS reserved word. Matches the emitter's
 * behavior 1:1 so the routing table this bridge produces always keys
 * on the same identifiers `_impl.<x>(…)` expects.
 */
export function safeIdent(witName: string): string {
  const camel = toLowerCamel(witName);
  return JS_RESERVED.has(camel) ? `${camel}_` : camel;
}

/**
 * A WIT function name pulled off a wasi-polyfill plugin's flat
 * `getImports()` record, split into its shape components so the bridge
 * can route free functions vs. resource-scoped functions correctly.
 *
 * v0.1 of the runtime-guest emitter registers routers only for free
 * functions in the imported interface (see
 * `wit-js-bindgen/src/emit/runtime_guest.rs` — `emit_provider_block`
 * filters `!is_resource_op(f)`). Resource methods and resource-drops
 * live in the returned {@link WitFunctionShape} tags so downstream
 * code can decide what to do with them (route through a separate
 * mechanism, warn, or drop).
 */
export type WitFunctionShape =
  | { kind: "free"; witName: string }
  | { kind: "method"; witName: string; resource: string; method: string }
  | { kind: "static"; witName: string; resource: string; method: string }
  | { kind: "constructor"; witName: string; resource: string }
  | { kind: "resource-new"; witName: string; resource: string }
  | { kind: "resource-drop"; witName: string; resource: string }
  | { kind: "resource-rep"; witName: string; resource: string };

/**
 * Classify a WIT flat function name — the canonical form
 * wasi-polyfill's `getImports()` returns, before jco's camelCase
 * transform.
 *
 * Examples:
 *   parseWitFlatName("get-environment")
 *     → { kind: "free", witName: "get-environment" }
 *   parseWitFlatName("[method]descriptor.read-via-stream")
 *     → { kind: "method", resource: "descriptor",
 *         method: "read-via-stream", witName: "..." }
 *   parseWitFlatName("[resource-drop]descriptor")
 *     → { kind: "resource-drop", resource: "descriptor", witName: "..." }
 */
export function parseWitFlatName(name: string): WitFunctionShape {
  const bracketMatch = name.match(/^\[([^\]]+)\](.*)$/);
  if (!bracketMatch) {
    return { kind: "free", witName: name };
  }
  const marker = bracketMatch[1]!;
  const rest = bracketMatch[2]!;
  switch (marker) {
    case "method": {
      const dot = rest.indexOf(".");
      if (dot < 0) throw new Error(`runtime-guest-bridge: malformed [method] name '${name}'`);
      return {
        kind: "method",
        witName: name,
        resource: rest.slice(0, dot),
        method: rest.slice(dot + 1),
      };
    }
    case "static": {
      const dot = rest.indexOf(".");
      if (dot < 0) throw new Error(`runtime-guest-bridge: malformed [static] name '${name}'`);
      return {
        kind: "static",
        witName: name,
        resource: rest.slice(0, dot),
        method: rest.slice(dot + 1),
      };
    }
    case "constructor":
      return { kind: "constructor", witName: name, resource: rest };
    case "resource-new":
      return { kind: "resource-new", witName: name, resource: rest };
    case "resource-drop":
      return { kind: "resource-drop", witName: name, resource: rest };
    case "resource-rep":
      return { kind: "resource-rep", witName: name, resource: rest };
    default:
      // Unknown bracket marker — treat as opaque free function so the
      // bridge doesn't drop routing for a forward-compatible name.
      return { kind: "free", witName: name };
  }
}
