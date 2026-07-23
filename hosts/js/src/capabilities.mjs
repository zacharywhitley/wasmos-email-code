// wasmcm:host/core-engine has no capability slots that need external
// wiring — every op is a wasm-engine primitive (compile, instantiate,
// call, memory ops). Capabilities that reach outside the sandbox
// (crypto, time, filesystem, ...) live one layer above, in the
// wasi-p2-* components that ride on top of this engine.
//
// This module exists to (a) match the pattern the adapters/browser
// shim in wasi-p2-rs uses, and (b) provide a hook the shim can grow
// into if a future core-engine op needs it (e.g. debug logging).

export function defaultCapabilities() {
    return {
        // Called for otherwise-unhandled host_* traces. Silent by default.
        onTrace() {},
    };
}
