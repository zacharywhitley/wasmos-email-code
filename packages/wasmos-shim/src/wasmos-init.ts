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

import { ShimError } from "./errors.js";

/** Numeric status codes returned by `init()`. */
export const WASMOS_INIT_STATUS = {
  ok: 0,
  configDecode: 1,
  probeFailure: 2,
  unsatisfiedRequirement: 3,
  policyForbidden: 4,
  providerInstantiationFailure: 5,
  handoffFailure: 6,
  other: 255,
} as const;

/** Phase-1 TLV envelope constants (must match the Rust side). */
const CONFIG_MAGIC = 0x4954_494e; // little-endian "INIT"
const CONFIG_VERSION = 1;
const WASM_PAGE_SIZE = 65536;

/** TLV field ids the guest recognises in Phase 1. */
export const WASMOS_INIT_FIELD = {
  runtimeProvider: 0x0100,
  runtimeFeaturesWanted: 0x0101,
  runtimeAllowProvisioning: 0x0102,
  desiredSystemRequired: 0x0200,
  desiredSystemPreferred: 0x0201,
  desiredSystemOptional: 0x0202,
  desiredSystemForbidden: 0x0203,
  controlPlane: 0x0900,
} as const;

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
export function encodeWasmosInitConfig(config: WasmosInitConfig = {}): Uint8Array {
  const encoder = new TextEncoder();
  const fields: Array<[number, Uint8Array]> = [];

  if (config.runtime?.provider !== undefined) {
    fields.push([
      WASMOS_INIT_FIELD.runtimeProvider,
      encoder.encode(config.runtime.provider),
    ]);
  }
  if (
    config.runtime?.featuresWanted !== undefined &&
    config.runtime.featuresWanted.length > 0
  ) {
    fields.push([
      WASMOS_INIT_FIELD.runtimeFeaturesWanted,
      encoder.encode(config.runtime.featuresWanted.join(",")),
    ]);
  }
  if (config.runtime?.allowProvisioning !== undefined) {
    fields.push([
      WASMOS_INIT_FIELD.runtimeAllowProvisioning,
      new Uint8Array([config.runtime.allowProvisioning ? 1 : 0]),
    ]);
  }
  const emitCsv = (id: number, list: readonly string[] | undefined) => {
    if (list === undefined || list.length === 0) return;
    fields.push([id, encoder.encode(list.join(","))]);
  };
  emitCsv(WASMOS_INIT_FIELD.desiredSystemRequired, config.desiredSystem?.required);
  emitCsv(WASMOS_INIT_FIELD.desiredSystemPreferred, config.desiredSystem?.preferred);
  emitCsv(WASMOS_INIT_FIELD.desiredSystemOptional, config.desiredSystem?.optional);
  emitCsv(WASMOS_INIT_FIELD.desiredSystemForbidden, config.desiredSystem?.forbidden);
  if (config.controlPlane !== undefined) {
    fields.push([WASMOS_INIT_FIELD.controlPlane, encoder.encode(config.controlPlane)]);
  }

  // 12 header bytes + per-field (4 id + 4 len + payload).
  let total = 12;
  for (const [, payload] of fields) total += 8 + payload.byteLength;

  const buf = new Uint8Array(total);
  const view = new DataView(buf.buffer);
  view.setUint32(0, CONFIG_MAGIC, /* littleEndian */ true);
  view.setUint32(4, CONFIG_VERSION, true);
  view.setUint32(8, fields.length, true);
  let cursor = 12;
  for (const [id, payload] of fields) {
    view.setUint32(cursor, id, true);
    view.setUint32(cursor + 4, payload.byteLength, true);
    buf.set(payload, cursor + 8);
    cursor += 8 + payload.byteLength;
  }
  return buf;
}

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
export async function instantiateWasmosInit(
  wasmBytes: Uint8Array | ArrayBuffer,
  options: WasmosInitOptions = {},
): Promise<WasmosInitResult> {
  if (typeof WebAssembly === "undefined") {
    throw new ShimError(
      "runtime-unavailable",
      "WebAssembly is not available in this environment",
    );
  }

  let module: WebAssembly.Module;
  if (options.module) {
    module = options.module;
  } else {
    // Copy into a fresh Uint8Array so the backing buffer is a plain
    // `ArrayBuffer` (not `SharedArrayBuffer`). Under TS 5.7+ the
    // `WebAssembly.compile` BufferSource position rejects the
    // discriminated union, same fix as digest.ts / snapshot-cache.ts.
    const bytes = wasmBytes instanceof Uint8Array
      ? new Uint8Array(wasmBytes)
      : new Uint8Array(wasmBytes);
    try {
      module = await WebAssembly.compile(bytes);
    } catch (err) {
      throw new ShimError(
        "configuration-invalid",
        `wasmos-init compile failed: ${(err as Error).message}`,
      );
    }
  }

  // Enforce the "no imports" invariant we rely on. If wasmos-init ever
  // grows a host import surface, the caller sees a specific error
  // rather than an opaque WebAssembly.LinkError.
  const imports = WebAssembly.Module.imports(module);
  if (imports.length > 0) {
    const shape = imports
      .map((i) => `${i.module}::${i.name} (${i.kind})`)
      .join(", ");
    throw new ShimError(
      "internal-error",
      `wasmos-init declares imports the shim does not know how to satisfy: ${shape}`,
    );
  }

  let instance: WebAssembly.Instance;
  try {
    instance = await WebAssembly.instantiate(module, {});
  } catch (err) {
    throw new ShimError(
      "internal-error",
      `wasmos-init instantiate failed: ${(err as Error).message}`,
    );
  }

  const memory = instance.exports["memory"];
  if (!(memory instanceof WebAssembly.Memory)) {
    throw new ShimError(
      "configuration-invalid",
      "wasmos-init is missing the exported `memory`",
    );
  }
  const init = instance.exports["init"];
  if (typeof init !== "function") {
    throw new ShimError(
      "configuration-invalid",
      "wasmos-init is missing the exported `init` function",
    );
  }

  const configBytes = encodeWasmosInitConfig(options.config);

  // Sidestep the guest's private bump allocator by claiming fresh
  // pages beyond the module's initial `(memory 21)`. wasmos-init
  // never invokes `memory.grow` itself, so the region we reserve
  // stays ours for the lifetime of the instance.
  const pagesNeeded = Math.max(1, Math.ceil(configBytes.byteLength / WASM_PAGE_SIZE));
  let configPtr: number;
  try {
    const previousPages = memory.grow(pagesNeeded);
    configPtr = previousPages * WASM_PAGE_SIZE;
  } catch (err) {
    throw new ShimError(
      "internal-error",
      `wasmos-init memory.grow(${pagesNeeded}) failed: ${(err as Error).message}`,
    );
  }

  // `memory.buffer` is a fresh ArrayBuffer after `grow`; the earlier
  // buffer is detached. Rebind before writing.
  const view = new Uint8Array(memory.buffer);
  view.set(configBytes, configPtr);

  const status = (init as (ptr: number, len: number) => number)(
    configPtr,
    configBytes.byteLength,
  );
  if (typeof status !== "number" || !Number.isInteger(status)) {
    throw new ShimError(
      "internal-error",
      `wasmos-init returned non-integer status: ${String(status)}`,
    );
  }

  return { status, module, instance };
}

/**
 * Human-readable label for a status code. Useful for logging and
 * for shaping errors when a caller wants to surface the failure.
 */
export function describeWasmosInitStatus(status: number): string {
  switch (status) {
    case WASMOS_INIT_STATUS.ok:
      return "ok (RUNNING)";
    case WASMOS_INIT_STATUS.configDecode:
      return "config-decode";
    case WASMOS_INIT_STATUS.probeFailure:
      return "probe-failure";
    case WASMOS_INIT_STATUS.unsatisfiedRequirement:
      return "unsatisfied-requirement";
    case WASMOS_INIT_STATUS.policyForbidden:
      return "policy-forbidden";
    case WASMOS_INIT_STATUS.providerInstantiationFailure:
      return "provider-instantiation-failure";
    case WASMOS_INIT_STATUS.handoffFailure:
      return "handoff-failure";
    case WASMOS_INIT_STATUS.other:
      return "other";
    default:
      return `unknown-status(${status})`;
  }
}
