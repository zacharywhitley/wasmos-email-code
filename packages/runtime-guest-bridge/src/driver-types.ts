/**
 * Type-only description of the runtime-guest driver contract this package
 * consumes. Mirrors the surface exposed by `@tegmentum/wasmos-browser`'s
 * `RuntimeGuestDriver` interface (see
 * `wit-js-bindgen/examples/wasmos-browser/src/wasmcm-runtime-guest-loader.d.mts`),
 * scoped to the methods this bridge and the W1a-emitted bindings actually
 * call. Kept as an interface here so downstream code depending only on
 * `@wasmos/runtime-guest-bridge` typechecks without needing
 * `@tegmentum/wasmos-browser` on the dev path.
 */
export interface RuntimeGuestDriver {
  /**
   * Register a host provider for the WIT interface `interfaceName`,
   * declaring how many WIT functions it exposes. Returns an opaque
   * provider handle the caller feeds back through
   * {@link RuntimeGuestDriver.instantiateWithImports}.
   */
  registerHostProvider(interfaceName: string, funcCount: number): number;

  /**
   * Bind a router callback for a previously-registered provider. The
   * callback receives the WIT function index (position in the interface's
   * function list, 0-based) and the tagged byte-frame argument payload,
   * and returns the tagged byte-frame return payload.
   *
   * JSPI-flavored drivers may accept `Promise<Uint8Array>`; sync-mode
   * drivers require a synchronous return. The runtime-guest role's v0.1
   * emitter targets the sync shape.
   */
  registerRouter(
    providerHandle: number,
    callback: (funcIdx: number, args: Uint8Array) => Uint8Array | Promise<Uint8Array>,
  ): void;

  /**
   * Parse a raw component `.wasm` blob and register it with the
   * runtime-guest. Returns an opaque component handle.
   */
  parseComponent(bytes: Uint8Array | ArrayBuffer): number;

  /**
   * Instantiate a previously-parsed component, wiring each declared
   * import to a host-provider handle.
   */
  instantiateWithImports(
    componentHandle: number,
    imports: readonly RuntimeImportBinding[],
  ): number;

  /**
   * Invoke a component export by canonical WIT name, passing a tagged
   * byte-frame argument payload; returns the tagged byte-frame result
   * payload.
   */
  callExport(
    instanceHandle: number,
    exportName: string,
    argFrame: Uint8Array | ArrayBuffer,
  ): Uint8Array;

  /**
   * Recover from a wasm trap by rolling the guest's dispatch stacks and
   * MAY_ENTER latch back to a resumable state. Optional on the driver
   * for older builds; guarded by callers with `typeof x === "function"`.
   */
  resetAfterTrap?(instanceHandle: number): void;
}

/**
 * A single import binding fed to
 * {@link RuntimeGuestDriver.instantiateWithImports}. Names a WIT
 * interface and the host-provider handle satisfying it.
 */
export interface RuntimeImportBinding {
  interfaceName: string;
  providerHandle: number;
}

/**
 * Signature of the byte-frame router callback the driver invokes for
 * each host call reaching a registered provider.
 */
export type ProviderRouter = (
  funcIdx: number,
  args: Uint8Array,
) => Uint8Array | Promise<Uint8Array>;
