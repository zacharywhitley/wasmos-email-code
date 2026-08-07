// D-019 Phase-1 shared types for the JS host-component runtime.
//
// The registry polymorphism (`ComponentImplementation::{Wasm, Host,
// Remote}`) exists here on the JS side per D-019 §"Consequences" —
// the abstraction is additive; existing Wasm-only Rust call sites
// remain unchanged. Phase-1 only wires the `Host` variant end-to-end
// (see `loader.ts` — `UnsupportedIsolationError` fires for worker
// (Phase-2) and portable-wasm (Phase-3) modes).

/**
 * Placeholder for the Phase-3 remote-transport shape. Not consumed
 * in Phase-1; the field exists so the `ComponentImplementation`
 * variant stays exhaustive from day one and downstream code that
 * pattern-matches on `.kind` handles every case without a runtime
 * check for a missing arm.
 */
export interface RemoteTransport {
  /**
   * Opaque handle a Phase-3 remote adapter fills in. The interface
   * is deliberately empty in Phase-1 — freezing a wire shape now
   * would foreclose design choices (WebSocket vs postMessage vs
   * WebTransport vs raw HTTP) the remote-transport landing needs
   * to make against a concrete use case.
   */
  readonly kind?: string;
}

/**
 * A single component implementation the registry can resolve. All
 * variants satisfy the same WIT world — resolution is WIT-driven
 * per D-019 §Decision property 1, not implementation-driven. A
 * consumer that asks the registry for `wasmos:log/log@0.1.0` does
 * not know or care which variant answered.
 *
 * - `wasm` — a `.wasm` component binary (bytes or a URL the loader
 *   will fetch). Phase-1 declares the variant but does not
 *   instantiate through it; the existing Wasm path in
 *   `wasmos-ui-runtime` handles Wasm components today.
 * - `host` — a JS host component, discriminated further by the
 *   `execution` field per D-019 §Decision property 3:
 *     - `execution: "trusted-realm"` — Phase-1. `module` is the ES
 *       module the loader dynamic-imported; direct in-realm
 *       invocation through a `HostAdapter`.
 *     - `execution: "worker"` — Phase-2. The extension module lives
 *       inside a `Worker` and the parent holds a proxy handle
 *       (`WorkerProxy`). `module` is deliberately absent — the
 *       parent MUST NOT reach a JS reference into the worker's
 *       realm; every interaction crosses the `postMessage`
 *       boundary. See `worker/proxy.ts`.
 * - `remote` — a Phase-3 remote-transport adapter. Placeholder in
 *   Phase-1; no codepath constructs the variant yet.
 */
export type ComponentImplementation =
  | { readonly kind: "wasm"; readonly binary: Uint8Array | URL }
  | {
      readonly kind: "host";
      readonly execution: "trusted-realm";
      readonly module: object;
      readonly world: string;
    }
  | {
      readonly kind: "host";
      readonly execution: "worker";
      readonly world: string;
    }
  | { readonly kind: "remote"; readonly transport: RemoteTransport };

/**
 * `wasmos-extension.json` manifest shape. Consumed by
 * `parseManifest` (validation + normalization) and by
 * `loadHostComponent` (loader dispatch).
 *
 * The schema accepts all three `isolation` values in Phase-1 so
 * Phase-2 + Phase-3 landings do not have to reshape the schema —
 * the loader is the layer that rejects the modes it does not yet
 * support (throws `UnsupportedIsolationError`).
 */
export interface WasmosExtensionManifest {
  /**
   * Human-readable extension name. Used by log messages, error
   * surfaces, and downstream marketplace tooling. Not required to
   * be globally unique — the registry keys on the WIT interface
   * identifier, not the manifest name.
   */
  readonly name: string;
  /**
   * Fully-qualified WIT world the extension implements. Includes
   * the interface path AND the version tag, e.g.
   * `wasmos:log/log-implementer@0.1.0`. The loader passes this to
   * `createHostAdapter` so the adapter can look the shape up in
   * the built-in world-descriptor table.
   */
  readonly world: string;
  /**
   * Relative path (from the manifest's location) to the ES module
   * that implements the world. The loader resolves it against the
   * `entrypointBase` argument at `loadHostComponent` call time,
   * then dynamic-imports the module.
   */
  readonly entrypoint: string;
  /**
   * Deployment target — `browser-js` (a JS module the browser's
   * ambient engine runs) or `wasm` (a `.wasm` component compiled
   * ahead-of-time — Phase-3 `componentize-js` output). Phase-1
   * only exercises `browser-js`; `wasm` is accepted so the schema
   * does not need to shift when Phase-3 lands.
   */
  readonly target: "browser-js" | "wasm";
  /**
   * Isolation policy per D-019 §Decision property 3.
   *
   * - `trusted-realm` — direct in-realm invocation. Phase-1's only
   *   supported mode. Appropriate for first-party extensions the
   *   application already trusts.
   * - `worker` — Phase-2. The extension runs in a `Worker`;
   *   capability calls cross a `postMessage` boundary. Loader
   *   throws `UnsupportedIsolationError` in Phase-1.
   * - `portable-wasm` — Phase-3. JS flows through `componentize-js`
   *   into an actual `.wasm` component with a bundled JS engine.
   *   Loader throws `UnsupportedIsolationError` in Phase-1.
   */
  readonly isolation: "trusted-realm" | "worker" | "portable-wasm";
  /**
   * Capabilities the extension needs granted at load time. Each
   * entry is a fully-qualified WIT interface identifier the
   * extension will import. Phase-1 does not enforce the list — the
   * host component consumes the interfaces the world declares
   * imports for — but the field is captured so a Phase-2+ loader
   * that mediates a worker's capability injection has the exact
   * grant set to hand across the boundary.
   */
  readonly capabilities: {
    readonly required: readonly string[];
  };
}
