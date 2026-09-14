/**
 * Component-val ↔ JS value marshaling for nested-component invocation.
 *
 * host:js/component defines the `component-val` variant with an
 * arena-based encoding for container types (record / variant / list /
 * option / result / tuple / enum / flags). Container cases store `u32`
 * indices into a separately-passed flat array of nodes; only the first
 * N entries in the arena are "roots" (function params / results).
 *
 * ## Symmetry note
 *
 * `unwrapArgs` (arena → JS) is well-defined: the WIT signature tells
 * jco's transpiled export exactly which JS shape to expect for each
 * kind of container. Records become plain objects with the field
 * names as keys; variants become `{ tag, val? }`; results become
 * `{ tag: 'ok' | 'err', val? }`; etc.
 *
 * `wrapResults` (JS → arena) is best-effort. We don't have the WIT
 * signature at hand, so we infer from the JS type:
 *   - primitives → their obvious cv-* tag
 *   - Uint8Array → cv-list-u8
 *   - other typed arrays → cv-list-s32 / u32 / s64 / u64
 *   - string[] → cv-list-string
 *   - Array<other> → cv-list (arena-referenced)
 *   - object → cv-record (own enumerable keys as field names)
 *   - undefined/null → cv-option none
 *   - `{ tag: 'ok' | 'err', ... }` and `{ tag: string, val?: ... }`
 *     → variant / result (heuristic — see comments)
 *
 * The tradeoff: a JS function returning `{tag: 'ok', val: 42}` is
 * ambiguous — could be a `result<s32, X>` or a plain record. We
 * prefer the variant/result interpretation because it's what jco's
 * exported wrappers actually produce for those WIT types.
 */

import type { ComponentVal } from './host-js.js'

/**
 * Reify the first `paramCount` entries in an arena as JS values.
 * Container cases follow arena-index references recursively.
 */
export function unwrapArgs(
  entries: readonly ComponentVal[],
  paramCount: number,
): unknown[] {
  const roots = entries.slice(0, paramCount)
  return roots.map((root) => unwrapNode(root, entries))
}

/**
 * Encode a list of JS return values as an arena. The first
 * `results.length` slots are the roots; container-typed roots push
 * their child nodes onto the arena and reference them by index.
 */
export function wrapResults(results: readonly unknown[]): ComponentVal[] {
  // Reserve the root slots up-front so root-referenced arena indices
  // stay stable while we walk each root's tree.
  const arena: (ComponentVal | undefined)[] = new Array(results.length).fill(undefined)
  results.forEach((v, i) => {
    arena[i] = wrapNode(v, arena)
  })
  // Fill any accidental holes (defensive — shouldn't happen).
  return arena.map((v, i) => {
    if (v === undefined) throw new Error(`wrap: arena hole at index ${i}`)
    return v
  })
}

// -----------------------------------------------------------------------------
// Unwrap
// -----------------------------------------------------------------------------

function unwrapNode(node: ComponentVal, arena: readonly ComponentVal[]): unknown {
  switch (node.tag) {
    // Primitives — self-contained.
    case 'cv-bool':
    case 'cv-s8':
    case 'cv-s16':
    case 'cv-s32':
    case 'cv-u8':
    case 'cv-u16':
    case 'cv-u32':
    case 'cv-s64':
    case 'cv-u64':
    case 'cv-f32':
    case 'cv-f64':
    case 'cv-char':
    case 'cv-string':
      return node.val

    // Typed-primitive list fast paths — pass the payload through.
    case 'cv-list-u8':
    case 'cv-list-s32':
    case 'cv-list-u32':
    case 'cv-list-s64':
    case 'cv-list-u64':
    case 'cv-list-string':
      return node.val

    case 'cv-kv-strings': {
      // list<tuple<string, string>> encoded as a flat alternating array.
      const flat = node.val as string[]
      if (flat.length % 2 !== 0) {
        throw new Error(`cv-kv-strings: payload length ${flat.length} is not even`)
      }
      const out: [string, string][] = []
      for (let i = 0; i < flat.length; i += 2) out.push([flat[i]!, flat[i + 1]!])
      return out
    }

    // Container cases — recurse through the arena.
    case 'cv-list':
    case 'cv-tuple': {
      const indices = node.val as number[]
      return indices.map((i) => followRef(i, arena))
    }

    case 'cv-record': {
      const fields = node.val as { name: string; value: number }[]
      const obj: Record<string, unknown> = {}
      for (const f of fields) obj[f.name] = followRef(f.value, arena)
      return obj
    }

    case 'cv-variant': {
      const v = node.val as { case: string; payload: number | undefined }
      return v.payload === undefined
        ? { tag: v.case }
        : { tag: v.case, val: followRef(v.payload, arena) }
    }

    case 'cv-option': {
      const idx = node.val as number | undefined
      return idx === undefined ? undefined : followRef(idx, arena)
    }

    case 'cv-result-ok': {
      const idx = node.val as number | undefined
      return idx === undefined ? { tag: 'ok' } : { tag: 'ok', val: followRef(idx, arena) }
    }

    case 'cv-result-err': {
      const idx = node.val as number | undefined
      return idx === undefined ? { tag: 'err' } : { tag: 'err', val: followRef(idx, arena) }
    }

    case 'cv-enum':
      return node.val

    case 'cv-flags':
      return node.val

    default:
      throw new Error(`unwrap: unknown component-val tag ${JSON.stringify(node.tag)}`)
  }
}

function followRef(idx: number, arena: readonly ComponentVal[]): unknown {
  const entry = arena[idx]
  if (entry === undefined) {
    throw new Error(`unwrap: arena index ${idx} out of range (arena size ${arena.length})`)
  }
  return unwrapNode(entry, arena)
}

// -----------------------------------------------------------------------------
// Wrap
// -----------------------------------------------------------------------------

/** Result / variant tag heuristic — matches what jco's exported wrappers emit. */
function looksLikeResult(v: object): v is { tag: 'ok' | 'err'; val?: unknown } {
  const t = (v as { tag?: unknown }).tag
  return t === 'ok' || t === 'err'
}

function looksLikeVariant(v: object): v is { tag: string; val?: unknown } {
  const t = (v as { tag?: unknown }).tag
  return typeof t === 'string'
}

function wrapNode(v: unknown, arena: (ComponentVal | undefined)[]): ComponentVal {
  if (v === undefined || v === null) return { tag: 'cv-option', val: undefined }
  if (typeof v === 'boolean') return { tag: 'cv-bool', val: v }
  if (typeof v === 'number') {
    return Number.isInteger(v) && v >= -2147483648 && v <= 2147483647
      ? { tag: 'cv-s32', val: v }
      : { tag: 'cv-f64', val: v }
  }
  if (typeof v === 'bigint') return { tag: 'cv-s64', val: v }
  if (typeof v === 'string') return { tag: 'cv-string', val: v }

  if (v instanceof Uint8Array) return { tag: 'cv-list-u8', val: v }
  if (v instanceof Int32Array) {
    return { tag: 'cv-list-s32', val: Array.from(v) }
  }
  if (v instanceof Uint32Array) {
    return { tag: 'cv-list-u32', val: Array.from(v) }
  }
  if (v instanceof BigInt64Array) {
    return { tag: 'cv-list-s64', val: Array.from(v) }
  }
  if (v instanceof BigUint64Array) {
    return { tag: 'cv-list-u64', val: Array.from(v) }
  }

  if (Array.isArray(v)) {
    // Fast path — homogeneous string arrays get the list-string tag.
    if (v.every((item) => typeof item === 'string')) {
      return { tag: 'cv-list-string', val: v as string[] }
    }
    const indices = v.map((item) => pushArena(wrapNode(item, arena), arena))
    return { tag: 'cv-list', val: indices }
  }

  if (typeof v === 'object') {
    // Result before variant — a plain object with tag 'ok'/'err' is
    // ambiguous, but jco's transpiled exports produce this exact
    // shape for WIT results, so the heuristic is safe in practice.
    if (looksLikeResult(v)) {
      const payload =
        'val' in v && v.val !== undefined ? pushArena(wrapNode(v.val, arena), arena) : undefined
      return v.tag === 'ok'
        ? { tag: 'cv-result-ok', val: payload }
        : { tag: 'cv-result-err', val: payload }
    }
    if (looksLikeVariant(v)) {
      const payload =
        'val' in v && v.val !== undefined ? pushArena(wrapNode(v.val, arena), arena) : undefined
      return { tag: 'cv-variant', val: { case: v.tag, payload } }
    }
    // Plain object → record. Field ordering is insertion order per
    // ES2015; jco's exported wrappers on the wasm side don't care
    // about field ordering, only names, so this is fine.
    const fields: { name: string; value: number }[] = []
    for (const [name, val] of Object.entries(v as Record<string, unknown>)) {
      fields.push({ name, value: pushArena(wrapNode(val, arena), arena) })
    }
    return { tag: 'cv-record', val: fields }
  }

  throw new Error(`wrap: cannot marshal JS value of type ${typeof v} into component-val`)
}

function pushArena(node: ComponentVal, arena: (ComponentVal | undefined)[]): number {
  arena.push(node)
  return arena.length - 1
}
