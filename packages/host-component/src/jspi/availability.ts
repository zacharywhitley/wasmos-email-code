// D-019 Phase-4 JSPI availability probe.
//
// The JSPI adapter's construction gates on the browser exposing
// `WebAssembly.Suspending` (the constructor that wraps an async JS
// function into a Wasm-import-shaped suspending value) AND
// `WebAssembly.promising` (the wrapper the Wasm caller side uses to
// make a synchronous-shaped export return a Promise). Both must be
// present — a browser that ships one but not the other cannot
// complete the round-trip and the adapter falls back to the plain
// `HostAdapter` (which requires explicit future/pollable plumbing at
// the WIT layer, per D-019 property 4).
//
// The probe is deliberately name-based rather than feature-testing
// through `new WebAssembly.Suspending(fn)` — a browser that exposes
// the constructor should always accept a plain async function; if a
// future engine tightens the acceptance predicate the adapter will
// throw at construction time with a JSPI-shaped error (see
// `JspiUnavailableError` in `./adapter.ts`) and the loader's silent
// fallback still applies.
//
// This function is a peer of `@wasmos/sdk`'s `jspiAvailable` (which
// comes from `@tegmentum/wasmos-browser` — the wit-js-bindgen
// runtime's own JSPI probe). Both must agree in practice; keeping a
// local copy here means `@wasmos/host-component/jspi` does not add a
// transitive dependency on `@wasmos/sdk` for callers that only need
// the host-component adapter.

/**
 * Returns `true` when both `WebAssembly.Suspending` and
 * `WebAssembly.promising` are present as callable values on the
 * ambient `WebAssembly` global. `false` otherwise — including when
 * `WebAssembly` itself is undefined (a non-browser, non-Node
 * environment) and when only one of the two constructors ships (a
 * partial JSPI rollout).
 *
 * Callers that want stricter behaviour — refusing to proceed when
 * JSPI is unavailable rather than falling back to explicit
 * future/pollable plumbing — check this predicate themselves and
 * skip the loader's `jspi: true` opt-in when it returns `false`.
 */
export function jspiAvailable(): boolean {
  const wa = (globalThis as { WebAssembly?: unknown }).WebAssembly;
  if (typeof wa !== "object" || wa === null) return false;
  const bag = wa as {
    Suspending?: unknown;
    promising?: unknown;
  };
  return typeof bag.Suspending === "function" && typeof bag.promising === "function";
}
