// Host-provider abstraction — Holdout-3.5 memory-mode wiring on the
// JS-cm lane.
//
// # Shape
//
// A host-provider represents a host-implemented WIT interface. The
// embedder registers one per interface it satisfies; the runtime-guest
// (either through the raw-extern `wasmcm_register_host_provider` /
// `wasmcm_host_provider_attach_memory` wire, or through the WIT-native
// `wasmos:host/embedder-api.host-provider` resource with its
// `constructor` + `attach-memory` methods) then routes canon-lower
// dispatch back through `embedder-callbacks.host-call` keyed on the
// provider's opaque handle.
//
// This module keeps the JS-side view — a plain-object slot with an
// optional `memory` context. It intentionally mirrors the WIT record
// shape (`host-provider-memory = { memory: u64, realloc: u64,
// string-encoding: variant }`) so the JS embedder passes the same
// values the Rust / JVM lanes pass, verbatim.
//
// Cross-lane parity:
//   * hosts/js/src/host-providers.mjs  (raw-extern JS shim's HostProvider class)
//   * hosts/rust-cm/src/embedder.rs    (::HostProvider struct)
//   * adapters/endive/…/HostProvider.java  (JVM POJO)
//
// The memory-mode context itself is opaque on this side — `memory` and
// `realloc` are 64-bit handles into the host's own handle table
// (`wasmcm_host_api::Handle::to_raw`), the guest re-hydrates them via
// `Handle::from_raw`, and the JS-cm host stores them as `bigint` so
// the u64 range survives untruncated across the marshaling boundary.

/**
 * Allowed values for the `string-encoding` field of a host-provider's
 * attached memory context. Mirrors the `variant string-encoding`
 * arm names in `wit/wasmos-host/embedder.wit` (kebab-case) — the
 * JS layer accepts both kebab-case and lowerCamel for embedder
 * ergonomics.
 */
export const STRING_ENCODINGS = Object.freeze([
    "utf8",
    "utf16",
    "latin1-or-utf16",
]);

const STRING_ENCODING_ALIASES = new Map([
    ["utf8", "utf8"],
    ["utf-8", "utf8"],
    ["utf16", "utf16"],
    ["utf-16", "utf16"],
    ["latin1-or-utf16", "latin1-or-utf16"],
    ["latin1OrUtf16", "latin1-or-utf16"],
]);

/**
 * Build a host-provider slot the JS-cm transport can register + attach
 * a memory-mode context onto later.
 *
 * @param {string} interfaceName   Fully-qualified WIT interface name
 *                                 (e.g. `wasip2:host/primitives@0.1.0`).
 * @param {number} numFuncs        Function count for bounds-checking on
 *                                 `embedder-callbacks.host-call`.
 * @param {Function|null} dispatch Optional `(funcIdx, argsBytes) =>
 *                                 ({ok: Uint8Array} | {err: string})`
 *                                 dispatcher; `null` for slots wired via
 *                                 `createTransport().registerHostCallback`
 *                                 separately.
 * @returns {object} Plain-object slot with `interfaceName`, `numFuncs`,
 *                   `dispatch`, `memory` (initially `null`), and an
 *                   `attachMemory(ctx)` method.
 */
export function createHostProvider(interfaceName, numFuncs, dispatch = null) {
    if (typeof interfaceName !== "string" || interfaceName.length === 0) {
        throw new TypeError("createHostProvider: interfaceName must be a non-empty string");
    }
    if (!Number.isInteger(numFuncs) || numFuncs < 0) {
        throw new TypeError("createHostProvider: numFuncs must be a non-negative integer");
    }
    if (dispatch !== null && typeof dispatch !== "function") {
        throw new TypeError("createHostProvider: dispatch must be a function or null");
    }
    return {
        interfaceName,
        numFuncs,
        dispatch,
        // Holdout-3.5 memory-mode opt-in — providers whose canon-lower
        // trampoline needs its OWN memory + realloc pair populate this
        // by calling `attachMemory(...)`. Providers that never do keep
        // `memory: null`, matching runtime-guest's
        // `ImportedInstance::HostCallback.memory = None` default.
        memory: null,
        /**
         * Attach a Holdout-3.5 memory-mode context.
         *
         * `ctx` is normalised — accepts `{memory, realloc,
         * stringEncoding}` (kebab-case `string-encoding` also
         * accepted). `memory` / `realloc` are `u64` handles: pass
         * `bigint`, or a `number` <= `Number.MAX_SAFE_INTEGER` (the
         * safe zone for u32 host handles). Anything else surfaces a
         * `TypeError` — see `normalizeMemoryContext`.
         *
         * Replace-semantics on repeated calls, matching the WIT
         * surface note on `host-provider.attach-memory` and the
         * runtime-guest `RuntimeState::attach_host_provider_memory`
         * implementation.
         *
         * @param {object} ctx
         * @returns {true} on success.
         */
        attachMemory(ctx) {
            this.memory = normalizeMemoryContext(ctx);
            return true;
        },
    };
}

/**
 * Normalise a raw `host-provider-memory` context into the internal
 * shape the transport handlers read.
 *
 * Coerces `memory` / `realloc` from `number` to `bigint` when they fit
 * within `Number.MAX_SAFE_INTEGER`; throws a `TypeError` otherwise. The
 * u64 range on the host side is populated by
 * `wasmcm_host_api::Handle::to_raw` which packs
 * `(generation << 32) | slot` — for the shapes we cross today (u32
 * slot + small generation counter) this stays inside the safe range,
 * but if a caller ever needs the full u64 range they MUST pass a
 * `bigint`, not a `number`.
 *
 * @param {object} ctx
 * @returns {{memory: bigint, realloc: bigint, stringEncoding: string}}
 */
export function normalizeMemoryContext(ctx) {
    if (!ctx || typeof ctx !== "object") {
        throw new TypeError("normalizeMemoryContext: ctx must be an object");
    }
    const memory = coerceU64Field(ctx.memory, "memory");
    const realloc = coerceU64Field(ctx.realloc, "realloc");
    const rawSe = ctx.stringEncoding ?? ctx["string-encoding"];
    if (typeof rawSe !== "string") {
        throw new TypeError(
            "normalizeMemoryContext: stringEncoding must be one of "
            + `${STRING_ENCODINGS.join(" | ")} (got ${typeof rawSe})`,
        );
    }
    const stringEncoding = STRING_ENCODING_ALIASES.get(rawSe);
    if (!stringEncoding) {
        throw new TypeError(
            `normalizeMemoryContext: unknown string-encoding '${rawSe}' `
            + `(expected one of ${STRING_ENCODINGS.join(" | ")})`,
        );
    }
    return { memory, realloc, stringEncoding };
}

function coerceU64Field(v, field) {
    if (typeof v === "bigint") {
        if (v < 0n) {
            throw new TypeError(
                `normalizeMemoryContext: ${field} must be a non-negative u64 handle (got ${v})`,
            );
        }
        return v;
    }
    if (typeof v === "number") {
        if (!Number.isFinite(v) || !Number.isInteger(v) || v < 0) {
            throw new TypeError(
                `normalizeMemoryContext: ${field} must be a non-negative integer (got ${v})`,
            );
        }
        // JS Number precision breaks past 2^53 — force the caller to
        // hand us a BigInt if they need the full u64 range. Handles
        // populated by `wasmcm_host_api::Handle::to_raw` stay well
        // inside the safe zone for slot ids < 2^32.
        if (v > Number.MAX_SAFE_INTEGER) {
            throw new TypeError(
                `normalizeMemoryContext: ${field}=${v} exceeds Number.MAX_SAFE_INTEGER `
                + "(2^53-1); pass a BigInt to preserve the full u64 range",
            );
        }
        return BigInt(v);
    }
    throw new TypeError(
        `normalizeMemoryContext: ${field} must be a bigint or a safe-integer number (got ${typeof v})`,
    );
}

/**
 * Handle-minting registry — parity with `hosts/js/src/host-providers.mjs`
 * shape but returns the plain-object slots this module produces.
 *
 * Handles start at `1` (matching the runtime-guest's non-zero return
 * contract on `wasmcm_register_host_provider`) and monotonically
 * increase; `0` is reserved as the "invalid / null" sentinel.
 */
export function createProviderRegistry() {
    const providers = new Map();
    let nextHandle = 1;

    return {
        register(provider) {
            if (!provider || typeof provider !== "object"
                || typeof provider.interfaceName !== "string"
                || !Number.isInteger(provider.numFuncs)) {
                throw new TypeError(
                    "createProviderRegistry.register: expected a slot from createHostProvider(...)",
                );
            }
            const handle = nextHandle++;
            providers.set(handle, provider);
            return handle;
        },
        lookup(handle) {
            if (!Number.isInteger(handle) || handle === 0) return null;
            return providers.get(handle) ?? null;
        },
        /**
         * Attach a memory-mode context to an already-registered
         * provider. Mirrors the runtime-guest's
         * `RuntimeState::attach_host_provider_memory` semantics:
         * returns `false` if the handle is unknown (matching the
         * `attach_memory_on_unknown_handle_returns_false` guest test);
         * otherwise stores the context and returns `true`.
         */
        attachMemory(handle, ctx) {
            const slot = this.lookup(handle);
            if (!slot) return false;
            slot.attachMemory(ctx);
            return true;
        },
        unregister(handle) {
            return providers.delete(handle);
        },
        size() {
            return providers.size;
        },
    };
}
