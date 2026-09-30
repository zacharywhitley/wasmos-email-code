/**
 * D1-instantiate: run the `wasmos-init.wasm` core module.
 *
 * ADR-0006 defines wasmos-init as a core-WebAssembly module with a
 * single ABI:
 *
 *   ```c
 *   u32 init(u32 config_ptr, u32 config_len);
 *   ```
 *
 * A `0` return means the state machine reached RUNNING. Non-zero is
 * one of the `InitErrorCause::status_code()` values from
 * `crates/wasmos-init/src/lib.rs`:
 *
 *   1 → config-decode
 *   2 → probe-failure
 *   3 → unsatisfied-requirement
 *   4 → policy-forbidden
 *   5 → provider-instantiation-failure
 *   6 → handoff-failure
 * 255 → other
 *
 * Default-features wasmos-init (what `just wasmos-init` builds) has
 * NO host imports — everything is bundled in the core module (the
 * bump allocator, the panic handler, the wasm32 stub probe). The
 * only thing the host must do is:
 *
 *   1. Compile / instantiate the module.
 *   2. Reserve a byte region inside the guest's linear memory.
 *   3. Encode a Phase-1 TLV `InitConfig` into that region.
 *   4. Call `init(ptr, len)`.
 *
 * Reserving the region needs care: the guest has its own private
 * bump allocator that already claims low addresses. We sidestep that
 * by calling `memory.grow` — the module never invokes `memory.grow`
 * itself (see `wasm-tools print dist/wasmos-init.wasm | grep -c
 * memory.grow` → 0), so pages we add beyond the initial `(memory 21)`
 * are ours for the lifetime of the instance.
 *
 * The Phase-1 TLV wire format (mirrors
 * `crates/wasmos-init/src/lib.rs` §"Minimal TLV wire format"):
 *
 *   [u32 magic = 0x4954_494E] [u32 version = 1] [u32 field_count]
 *   { u32 field_id | u32 payload_len | payload_len bytes } × field_count
 *
 * Everything is little-endian. Unknown field ids are silently
 * skipped by the guest so this codec can add fields ahead of the
 * guest without breaking older decoders.
 */
/** Numeric status codes returned by `init()`. */
export declare const WASMOS_INIT_STATUS: {
    readonly ok: 0;
    readonly configDecode: 1;
    readonly probeFailure: 2;
    readonly unsatisfiedRequirement: 3;
    readonly policyForbidden: 4;
    readonly providerInstantiationFailure: 5;
    readonly handoffFailure: 6;
    readonly other: 255;
};
/** TLV field ids the guest recognises in Phase 1. */
export declare const WASMOS_INIT_FIELD: {
    readonly runtimeProvider: 256;
    readonly runtimeFeaturesWanted: 257;
    readonly runtimeAllowProvisioning: 258;
    readonly desiredSystemRequired: 512;
    readonly desiredSystemPreferred: 513;
    readonly desiredSystemOptional: 514;
    readonly desiredSystemForbidden: 515;
    readonly controlPlane: 2304;
};
/**
 * High-level shape of the Phase-1 config. Every field is optional;
 * omitted fields fall back to the guest's resolver defaults.
 *
 * The Rust `InitConfig` has additional axes (`security_policy`,
 * `module_policy`, `logging`, `audit`, `storage`, `networking`) that
 * do not yet have TLV field ids assigned in Phase 1 and are
 * therefore not encodable from this side. That matches the Rust
 * codec's own coverage — extending either side requires a paired
 * change.
 */
export interface WasmosInitConfig {
    readonly runtime?: {
        readonly provider?: string;
        readonly featuresWanted?: readonly string[];
        readonly allowProvisioning?: boolean;
    };
    readonly desiredSystem?: {
        readonly required?: readonly string[];
        readonly preferred?: readonly string[];
        readonly optional?: readonly string[];
        readonly forbidden?: readonly string[];
    };
    readonly controlPlane?: string;
}
/** Successful outcome of {@link instantiateWasmosInit}. */
export interface WasmosInitResult {
    /** Status the exported `init` function returned. `0` == RUNNING. */
    readonly status: number;
    /** The compiled module (reusable across instantiations). */
    readonly module: WebAssembly.Module;
    /** The instance the status was observed on. */
    readonly instance: WebAssembly.Instance;
}
/**
 * Encode a {@link WasmosInitConfig} into Phase-1 TLV bytes.
 *
 * A caller passing no arguments (or `{}`) gets a valid minimal
 * envelope — magic + version + zero fields — which the guest
 * decodes to `InitConfig::default()`.
 */
export declare function encodeWasmosInitConfig(config?: WasmosInitConfig): Uint8Array;
/** Optional customisation hooks for {@link instantiateWasmosInit}. */
export interface WasmosInitOptions {
    /**
     * Config to hand the guest. Defaults to `{}` — an empty envelope,
     * which asks the guest to boot with resolver defaults.
     */
    readonly config?: WasmosInitConfig;
    /**
     * Pre-compiled module. When present, skips the streaming-compile
     * step; useful for snapshot / warm-cache paths (a compiled module
     * is reusable across boots).
     */
    readonly module?: WebAssembly.Module;
}
/**
 * Compile-and-instantiate wasmos-init, then invoke `init()` with the
 * encoded config.
 *
 * Provides no imports (default-features wasmos-init declares none —
 * see the module-level doc). If a future opt-in build introduces
 * host imports, this function will surface an `internal-error` shim
 * failure describing the missing imports; the caller must then
 * supply a bespoke instantiator until the shim can satisfy them.
 *
 * @throws {@link ShimError} — tag `runtime-unavailable` when the host
 *   has no `WebAssembly`; `configuration-invalid` when the module
 *   bytes are malformed or missing the required `init` / `memory`
 *   exports; `internal-error` for import mismatches or `memory.grow`
 *   refusals.
 */
export declare function instantiateWasmosInit(wasmBytes: Uint8Array | ArrayBuffer, options?: WasmosInitOptions): Promise<WasmosInitResult>;
/**
 * Human-readable label for a status code. Useful for logging and
 * for shaping errors when a caller wants to surface the failure.
 */
export declare function describeWasmosInitStatus(status: number): string;
