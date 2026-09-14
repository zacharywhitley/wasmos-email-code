// wasmcm:host/component-runtime implementation.
//
// Consumers pass an already-booted RuntimeGuest (from runtime_guest.mjs)
// plus a resource registry; this module exposes the trait-shaped object
// wit-js-bindgen expects at Impls["wasmcm:host/component-runtime@0.1.0"].

import { encodeFrame, decodeFrame, CodecError } from "./codec.mjs";
import { Component, Instance, makeRegistry } from "./resources.mjs";

/**
 * Build the wasmcm:host/component-runtime impl object.
 *
 * @param {object} deps
 * @param {import("./runtime_guest.mjs").RuntimeGuest} deps.runtimeGuest
 * @returns object with { componentRuntime, componentRegistry, instanceRegistry }
 *   suitable for wit-js-bindgen's createImportBag `impls` bag.
 */
export function createComponentRuntime({ runtimeGuest }) {
    const componentRegistry = makeRegistry();
    const instanceRegistry = makeRegistry();

    const componentRuntime = {
        Component,
        Instance,

        compile(bytes) {
            try {
                const handle = runtimeGuest.parseComponent(Uint8Array.from(bytes));
                const rec = new Component(handle);
                componentRegistry.insert(rec);
                return { tag: "ok", val: rec };
            } catch (e) {
                return { tag: "err", val: mkError("invalid", e?.message ?? String(e)) };
            }
        },

        instantiate(c, caps) {
            if (caps && caps.length > 0) {
                return {
                    tag: "err",
                    val: mkError(
                        "unsupported-feature",
                        "component-runtime.instantiate: non-empty caps not yet supported (parity with wasmcm-cm-host-rust MVP)",
                    ),
                };
            }
            try {
                const instHandle = runtimeGuest.instantiate(c.handle);
                const rec = new Instance(instHandle);
                instanceRegistry.insert(rec);
                return { tag: "ok", val: rec };
            } catch (e) {
                return { tag: "err", val: mkError("uninstantiable", e?.message ?? String(e)) };
            }
        },

        invoke(i, exportName, args) {
            try {
                const argFrame = encodeFrame(args);
                const resBytes = runtimeGuest.callExport(i.handle, exportName, argFrame);
                if (resBytes.byteLength === 0) return { tag: "ok", val: [] };
                const decoded = decodeFrame(resBytes);
                return { tag: "ok", val: decoded };
            } catch (e) {
                if (e instanceof CodecError) {
                    const kind = e.kind === "unsupported" ? "unsupported-feature" : "invalid";
                    return { tag: "err", val: mkError(kind, e.message) };
                }
                return { tag: "err", val: mkError("trap", e?.message ?? String(e), { trapCode: "other" }) };
            }
        },

        componentExportNames(_c) {
            return [];
        },

        instanceExportNames(_i) {
            return [];
        },
    };

    return { componentRuntime, componentRegistry, instanceRegistry };
}

// core-engine error variants match wasm-cm/wit/core-engine.wit's `variant error`.
// wit-js-bindgen expects { tag, val? } shape.
function mkError(tag, message, extra) {
    switch (tag) {
        case "malformed":
        case "invalid":
        case "unlinkable":
        case "uninstantiable":
        case "compile":
        case "unsupported-feature":
        case "io":
            return { tag, val: message };
        case "invalid-handle":
            return { tag };
        case "trap": {
            const code = extra?.trapCode ?? "other";
            if (code === "other") return { tag: "trap", val: { tag: "other", val: message } };
            return { tag: "trap", val: { tag: code } };
        }
        default:
            return { tag: "invalid", val: message };
    }
}
