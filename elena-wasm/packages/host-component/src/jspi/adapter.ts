// D-019 Phase-4 JSPI adapter.
//
// A synchronous-shaped Wasm caller cannot await a JavaScript
// Promise directly — the caller returns to its host through the
// canonical-ABI trampoline before the Promise resolves. WIT models
// asynchrony explicitly (`future<T>` / `pollable`) so the contract
// stays honest across every host, but on browsers that ship
// JavaScript Promise Integration (JSPI) an ergonomic shortcut is
// available: `WebAssembly.Suspending` wraps an async JS function
// into an import value whose invocation, from inside a
// `WebAssembly.promising`-wrapped export call, suspends the Wasm
// stack until the Promise resolves. The suspending → promising
// round-trip is invisible to the source-level Wasm — from its POV
// the import returned synchronously with the resolved value.
//
// This module wraps a `HostAdapter` (Phase-1 trusted-realm or
// Phase-2 worker-proxy — both surface `invoke(method, args) →
// unknown | Promise<unknown>`) in a JSPI-friendly facade. The
// `suspendingImports` field is the load-bearing surface: a map of
// method name → `WebAssembly.Suspending` value ready to hand to
// `WebAssembly.instantiate(..., imports)` as one of the extension
// world's imported function slots. The Wasm side of the same
// bundle must be wrapped with `WebAssembly.promising` at its
// export edge; that's the caller's responsibility, not the
// adapter's.
//
// The plain-JS `invoke(name, args)` still returns a `Promise<unknown>`
// — same shape as the underlying adapter's method. JSPI is a
// transport-level optimization for the Wasm caller path; it does
// not change how JS callers observe the adapter.
//
// Fallback discipline (per D-019 property 4 + the loader's silent-
// with-warning contract): if JSPI is unavailable at construction
// time, `createJspiAdapter` throws `JspiUnavailableError`. Callers
// who want strict behaviour catch it and refuse to proceed; the
// loader catches it and falls back to the plain `HostAdapter`.

import type { HostAdapter } from "../adapter.js";
import { jspiAvailable } from "./availability.js";

/**
 * Structured failure `createJspiAdapter` throws when the browser
 * does not expose the JSPI constructors this module requires. The
 * error carries a `.reason` string a caller can pattern-match on to
 * distinguish "no `WebAssembly` global at all" from "constructor
 * present but partial JSPI shape" (the second is a plausible
 * shape for a browser in the middle of shipping the feature).
 *
 * Loaders that call `createJspiAdapter` from an opt-in `jspi: true`
 * option catch this class specifically and fall back to the plain
 * `HostAdapter` with a warning; callers that use the adapter
 * directly can catch it themselves and decide whether to throw
 * upward or to skip the JSPI path.
 */
export class JspiUnavailableError extends Error {
  public override readonly name = "JspiUnavailableError";
  public readonly reason: string;

  public constructor(reason: string = "WebAssembly.Suspending / WebAssembly.promising not available") {
    super(`JspiUnavailableError: ${reason}`);
    this.reason = reason;
  }
}

/**
 * The JSPI-wrapped adapter surface. Structurally compatible with
 * `HostAdapter` — `world`, `interfaceId`, `methods`, and `invoke`
 * carry the same semantics — plus a `suspendingImports` field the
 * Wasm-caller side plugs into `WebAssembly.instantiate` as the
 * import object for the extension world's function slots.
 *
 * Every entry in `suspendingImports` is a `WebAssembly.Suspending`
 * value (typed as `unknown` because the DOM typings for JSPI have
 * not converged on a single shape across TypeScript releases; the
 * value is what the JSPI constructor returned). Passing an entry
 * into a `WebAssembly.instantiate` imports table under the
 * appropriate module + name key is what activates the suspending
 * bridge; passing it as a plain callable would ignore JSPI entirely
 * and behave as an ordinary Promise-returning function.
 *
 * The `jspi: true` marker is a compile-time discriminant callers
 * can use to narrow `HostAdapter | JspiAdapter` unions — for
 * example, "this component was mounted with JSPI wrapping, log a
 * different metric label."
 */
export interface JspiAdapter extends HostAdapter {
  readonly jspi: true;
  readonly suspendingImports: Readonly<Record<string, unknown>>;
  invoke(name: string, args: readonly unknown[]): Promise<unknown>;
}

type SuspendingCtor = new (fn: (...args: unknown[]) => unknown) => unknown;

/**
 * Wrap a `HostAdapter` in a JSPI-friendly facade.
 *
 * Behaviour:
 * - Probes `jspiAvailable()` at construction time. If JSPI is not
 *   present on this browser, throws `JspiUnavailableError`. The
 *   throw is at construction — callers that want strict behaviour
 *   see the failure before they wire the adapter into their Wasm
 *   instantiation graph.
 * - For each method on `hostAdapter.methods`, produces a
 *   `WebAssembly.Suspending`-wrapped value that, from an async
 *   perspective, delegates to `hostAdapter.invoke(name, args)` and
 *   returns its Promise. The wrapping is what makes the value
 *   suspendable — passing a plain async function into a
 *   `WebAssembly.promising`-wrapped Wasm export would NOT suspend;
 *   the Suspending constructor is what marks the import as a
 *   suspension point.
 * - The plain-JS `invoke(name, args)` delegates directly to the
 *   underlying adapter's `invoke` (coerced to a Promise so callers
 *   can `await` uniformly regardless of whether the underlying
 *   adapter is synchronous trusted-realm or asynchronous
 *   worker-proxy).
 *
 * The returned adapter is frozen — the caller cannot mutate the
 * `methods` or `suspendingImports` maps after construction. This
 * matches the discipline `createHostAdapter` applies.
 *
 * The wrapping is stateless — `createJspiAdapter(hostAdapter)`
 * called twice on the same `hostAdapter` returns two independent
 * facades whose `suspendingImports` differ by object identity. The
 * underlying `HostAdapter`'s methods are shared (both facades
 * ultimately call the same underlying function references), which
 * matches the "wrap, don't clone" contract of the Phase-1 adapter.
 */
export function createJspiAdapter(hostAdapter: HostAdapter): JspiAdapter {
  if (!jspiAvailable()) {
    const wa = (globalThis as { WebAssembly?: unknown }).WebAssembly;
    const reason =
      typeof wa === "undefined"
        ? "no WebAssembly global"
        : typeof (wa as { Suspending?: unknown }).Suspending !== "function"
        ? "WebAssembly.Suspending is not a function"
        : "WebAssembly.promising is not a function";
    throw new JspiUnavailableError(reason);
  }

  const Suspending = (
    (globalThis as unknown as { WebAssembly: { Suspending: SuspendingCtor } })
      .WebAssembly.Suspending
  );

  const suspendingImports: Record<string, unknown> = {};
  const methodNames = Object.keys(hostAdapter.methods);
  for (const name of methodNames) {
    // Each imported function is authored as an async wrapper that
    // routes through the underlying adapter's `invoke`. Two reasons
    // to route through `invoke` rather than through `methods[name]`
    // directly:
    //   1. `invoke` performs the arity check + method-lookup guard
    //      the plain-JS API relies on — the JSPI bridge should
    //      surface the SAME failures a JS caller would see.
    //   2. When the underlying adapter is a `WorkerProxy`,
    //      `methods[name]` and `invoke` route to different code
    //      paths (the proxy synthesises `methods` from an unknown
    //      surface for compatibility, but `invoke` is the primary
    //      dispatch). Going through `invoke` is the stable pipe.
    const wrapped = async (...args: unknown[]): Promise<unknown> => {
      return hostAdapter.invoke(name, args);
    };
    suspendingImports[name] = new Suspending(wrapped);
  }

  return Object.freeze({
    jspi: true as const,
    world: hostAdapter.world,
    interfaceId: hostAdapter.interfaceId,
    methods: hostAdapter.methods,
    suspendingImports: Object.freeze(suspendingImports),
    async invoke(name: string, args: readonly unknown[]): Promise<unknown> {
      return hostAdapter.invoke(name, args);
    },
  });
}

/**
 * Type guard for the `HostAdapter | JspiAdapter` union. Returns
 * `true` when the adapter was constructed via `createJspiAdapter`
 * (identified by the `jspi: true` discriminant). Callers use this
 * when routing a metrics label or a debug annotation based on
 * whether the JSPI path is active — the underlying dispatch is
 * identical either way.
 */
export function isJspiAdapter(
  adapter: HostAdapter | JspiAdapter,
): adapter is JspiAdapter {
  return (adapter as { jspi?: unknown }).jspi === true;
}
