// D-019 Phase-1+2+3 shared types for the JS host-component runtime.
//
// The registry polymorphism (`ComponentImplementation::{Wasm, Host,
// Remote}`) exists here on the JS side per D-019 §"Consequences" —
// the abstraction is additive; existing Wasm-only Rust call sites
// remain unchanged. Phase-1 wired the trusted-realm `Host` variant
// end-to-end, Phase-2 lit up the worker execution of the `Host`
// variant, Phase-3 wires the `Wasm` variant as the fallback
// artefact `componentize-js` produces for non-browser hosts.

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
 * - `wasm` — a `.wasm` component artifact (bytes or a URL the
 *   loader will fetch). Phase-3 constructs this variant when a
 *   caller wants to deploy a JS extension under a non-browser host
 *   (Wasmtime / WAMR / Nanos / a native WasmOS instance). `world`
 *   is the fully-qualified WIT world the component satisfies so
 *   downstream tooling can pair it with a registry key without
 *   re-parsing the component. Instantiation lives OUTSIDE this
 *   package — `wasmos-ui-runtime` on the browser side, or the
 *   wasm-component-model runtime the non-browser host provides.
 * - `host` — a JS host component, discriminated further by the
 *   `execution` field per D-019 §Decision property 3:
 *     - `execution: "trusted-realm"` — Phase-1. `module` is the ES
 *       module the loader dynamic-imported; direct in-realm
 *       invocation through a `HostAdapter`. Phase-3 also uses this
 *       variant as the browser-side fallback for a
 *       `portable-wasm` manifest: the browser dynamic-imports the
 *       JS source directly (no embedded engine cost) and the
 *       `.wasm` artefact is what non-browser hosts consume.
 *     - `execution: "worker"` — Phase-2. The extension module lives
 *       inside a `Worker` and the parent holds a proxy handle
 *       (`WorkerProxy`). `module` is deliberately absent — the
 *       parent MUST NOT reach a JS reference into the worker's
 *       realm; every interaction crosses the `postMessage`
 *       boundary. See `worker/proxy.ts`.
 *     - `execution: "portable-wasm"` — W2 (2026-08-10). The extension
 *       runs as a `componentize-js`-produced `.wasm` component,
 *       instantiated via the wasm-cm runtime-guest driver from
 *       `@tegmentum/wasmos-browser` and bound through
 *       `wit-js-bindgen --role runtime-guest`-emitted bindings —
 *       no jco, no wasi-polyfill. The extension's exported WIT
 *       interface is surfaced through the HostAdapter shape so
 *       consumers see the same call surface as trusted-realm /
 *       worker execution. `module` is deliberately absent — the
 *       backing implementation is the wasm instance, not a JS
 *       module object; the adapter is the only handle the parent
 *       keeps into the extension.
 * - `remote` — a remote-transport adapter. Placeholder — no
 *   codepath constructs the variant yet.
 *
 * `binary` on the `wasm` variant remains for callers already
 * consuming it (registry.test.ts pre-Phase-3). Phase-3+ callers
 * SHOULD prefer `artifact` — same shape, clearer name for the
 * `componentize-js`-produced component.
 */
export type ComponentImplementation =
  | {
      readonly kind: "wasm";
      readonly artifact: Uint8Array | URL;
      readonly world: string;
      /**
       * Alias for `artifact` — pre-Phase-3 callers used `binary`;
       * kept as a deprecated alias so existing consumers stay
       * compiling. New code should read `artifact` and ignore
       * `binary`.
       * @deprecated read `artifact` instead
       */
      readonly binary?: Uint8Array | URL;
    }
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
  | {
      readonly kind: "host";
      readonly execution: "portable-wasm";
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
  /**
   * Optional Phase-3 portable-wasm build metadata. Present when the
   * manifest declares `isolation: "portable-wasm"`; the pack script
   * (`scripts/pack-portable.mjs`) reads `wit` + `output` to invoke
   * `componentize-js`, then re-emits a sibling manifest with
   * `artifact` populated so a downstream non-browser host loader
   * can locate the produced `.wasm` component without re-running
   * the build.
   *
   * When present in a browser-realm load, the loader falls back to
   * `browserFallback` for the actual in-realm execution — Phase-3's
   * insight is that the wasm artefact is what non-browser hosts
   * consume; the browser still runs the JS directly.
   */
  readonly portable?: {
    /**
     * Path (relative to the manifest) to the WIT directory or file
     * `componentize-js` binds against. The world named in the
     * top-level `world` field must resolve inside this WIT source.
     */
    readonly wit: string;
    /**
     * Path (relative to the manifest) the pack script writes the
     * produced `.wasm` component to. Defaults to
     * `dist/extension.component.wasm` when absent.
     */
    readonly output?: string;
    /**
     * URL / relative path pointing at the produced `.wasm` artefact.
     * Populated by the pack script when it emits a companion
     * manifest; consumers on non-browser hosts read this to locate
     * the artefact without re-running the build.
     */
    readonly artifact?: string;
    /**
     * Path (relative to the manifest) pointing at the runtime-guest
     * bindings module — the ESM emitted by `wit-js-bindgen --role
     * runtime-guest` against the `portable.artifact` wasm binary.
     * The module exports `bindRuntimeGuest(driver, instanceHandle)`
     * + `registerHostProviders(driver, impls)` — the loader consumes
     * both to wire the wasm through the wasm-cm runtime-guest driver
     * in `@tegmentum/wasmos-browser`.
     *
     * When both `artifact` AND `bindings` are populated (typically by
     * the pack script), a browser-realm loader takes the real
     * runtime-guest path — parseComponent → registerHostProviders →
     * instantiateWithImports → bindRuntimeGuest — and surfaces the
     * exported interface as a HostAdapter. When one or both are
     * absent, the loader falls back to the `browserFallback` mode
     * (trusted-realm or worker) so a manifest that hasn't been
     * packed yet still loads. See W2 in
     * `docs/vela-wasmos-browser-runtime.md`.
     */
    readonly bindings?: string;
    /**
     * Which isolation the browser realm should fall back to when
     * loading a `portable-wasm` manifest that does NOT have both
     * `artifact` + `bindings` populated. `trusted-realm` (the
     * default) dynamic-imports the JS entrypoint in-realm; `worker`
     * routes through the Phase-2 worker harness. When the manifest
     * IS packed (artifact + bindings both present), this field is
     * ignored — the loader instantiates the wasm via the runtime-
     * guest driver instead.
     */
    readonly browserFallback?: "trusted-realm" | "worker";
  };
}
