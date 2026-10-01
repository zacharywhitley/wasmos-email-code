/**
 * wasmcm wire-protocol adapter for @wasmos/wasi-plugins.
 *
 * `@wasmos/wasi-plugins` exposes WASI implementations through the
 * canonical `PluginInstance.getImports()` protocol — a flat record
 * keyed by WIT canonical-ABI function names (`get-stdout`,
 * `[method]output-stream.write`, …).  That is the right shape for
 * typed callers that know the ABI at compile time (e.g. the
 * `runtime-guest-bridge`'s `buildWasiImpls` walker).
 *
 * `wasmcm-runtime-guest`'s component-level dispatch takes a
 * different shape: the host registers a provider per interface via
 * `wasmcm_register_host_provider(interfaceName, numFuncs)`, and
 * each guest-side call surfaces as `(funcIdx, argsFrame: Uint8Array)
 * → resultFrame: Uint8Array` — the function index is positional
 * within a per-interface wire-order NAMES table, and the args are
 * encoded through `@wasmos/codec`.
 *
 * This module bridges the two: given a `PluginInstance` and a
 * per-interface `WasmcmInterfaceSpec` (NAMES + per-slot
 * decoder/encoder), it returns a router closure that
 * `wasmcm_register_host_provider` can consume.
 *
 * The resulting registrations are shaped as `{interfaceName,
 * numFuncs, makeRouter}` — the exact tuple cognition's
 * `WasmosBrowserInvoker` builds its spec list from.  Future wasmos
 * hosts of the wasmcm wire protocol can consume the same tuple.
 */

import type { PluginInstance } from '../core/types.js'
import {
  type ComponentValue,
  decodeFrame,
  encodeFrame,
} from '@wasmos/codec'

/**
 * Codec for a single function slot inside a wasmcm interface.
 *
 * `decode` sees the decoded `ComponentValue[]` already popped off
 * the arg frame.  It materialises JS-native arg values to pass to
 * the plugin's canonical implementation (`get-stdout` takes no args
 * and returns a resource handle; `[method]output-stream.write`
 * takes `(this: borrow, contents: list<u8>)` and returns `result`).
 *
 * `encode` sees the plugin's return value and materialises a
 * `ComponentValue[]` the frame encoder can serialise.
 */
export interface WasmcmFuncCodec {
  /** Decode a frame's arg values into JS-native args for the plugin fn. */
  decode: (args: ComponentValue[]) => unknown[]
  /** Encode a plugin fn's return value into frame output values. */
  encode: (ret: unknown) => ComponentValue[]
}

/**
 * Spec for a single wasmcm interface: wire-order NAMES + per-slot codec.
 *
 * The `names` array is positional — `names[i]` is the WIT function
 * name at slot `i` in the wasmcm registration.  Both the slot count
 * and the order must match the composed `.wasm`'s declared outer
 * interface.  `wasm-tools component wit <path>` prints the shape.
 *
 * Version-aliased interfaces (same ABI across @0.2.3 and @0.2.12)
 * share the same spec; the caller lists both interface names via
 * `createWasmcmRegistration({...spec, interfaceNames: [...]})`.
 */
export interface WasmcmInterfaceSpec {
  /** Function slots in wasmcm wire order. */
  names: readonly string[]
  /** Per-slot codec; indexed parallel to `names`. */
  codecs: readonly WasmcmFuncCodec[]
}

/**
 * One registration entry — the shape wasmcm-runtime-guest hosts
 * consume.  Compatible with cognition's `WasmosBrowserInvoker`
 * `buildImportRouters()` list element.
 */
export interface WasmcmRegistration {
  interfaceName: string
  numFuncs: number
  makeRouter: () => WasmcmRouter
}

/** Router closure signature wasmcm-runtime-guest calls into. */
export type WasmcmRouter = (
  funcIdx: number,
  argsFrame: Uint8Array,
) => Uint8Array | Promise<Uint8Array>

/**
 * Build a `WasmcmRouter` from a plugin instance + interface spec.
 *
 * Dispatches each slot through `pluginInstance.getImports()[name]`,
 * decoding args via the slot's codec and encoding the return.
 * Unknown slot indices throw an unambiguous error so a wire-order
 * mismatch surfaces at the first call rather than deep inside the
 * guest.
 */
export function makeWasmcmRouter(
  plugin: PluginInstance,
  spec: WasmcmInterfaceSpec,
): WasmcmRouter {
  const imports = plugin.getImports()
  return async (funcIdx: number, argsFrame: Uint8Array): Promise<Uint8Array> => {
    if (funcIdx >= spec.names.length) {
      throw new Error(
        `wasmcm: funcIdx ${funcIdx} out of range for interface ` +
          `(numFuncs=${spec.names.length}; names=${JSON.stringify(spec.names)})`,
      )
    }
    const name = spec.names[funcIdx]!
    const impl = imports[name] as ((...a: unknown[]) => unknown) | undefined
    if (typeof impl !== 'function') {
      throw new Error(
        `wasmcm: plugin provides no impl for '${name}' (slot ${funcIdx}); ` +
          `available=${Object.keys(imports).join(', ')}`,
      )
    }
    const codec = spec.codecs[funcIdx]!
    const argValues = decodeFrame(argsFrame)
    const jsArgs = codec.decode(argValues)
    const ret = await impl(...jsArgs)
    const outValues = codec.encode(ret)
    return encodeFrame(outValues)
  }
}

/**
 * Build one or more `WasmcmRegistration` entries from a plugin +
 * spec + list of interface names (one per WIT version to serve).
 *
 * The same plugin instance backs every version alias — the ABI is
 * identical across the 0.2.x range.
 */
export function createWasmcmRegistrations(opts: {
  plugin: PluginInstance
  spec: WasmcmInterfaceSpec
  interfaceNames: readonly string[]
}): WasmcmRegistration[] {
  const { plugin, spec, interfaceNames } = opts
  // Share one router across every version alias so stream handles,
  // exit state, etc. register in a single table.
  const router = makeWasmcmRouter(plugin, spec)
  return interfaceNames.map((interfaceName) => ({
    interfaceName,
    numFuncs: spec.names.length,
    makeRouter: () => router,
  }))
}
