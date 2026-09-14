// D-019 Phase-1 worked example — the JS module implementing
// `wasmos:log/log-implementer@0.1.0`. Under the manifest sitting
// alongside this file, `@wasmos/host-component`'s loader
// dynamic-imports this module, wraps its `write` export in a
// HostAdapter that enforces the WIT-declared shape (level enum +
// string message), and returns a HostComponent the consumer
// registers against a HostComponentRegistry.
//
// The extension keeps a small ring buffer so a test or a UI can
// read back what was logged. It also mirrors to `console[level]`
// so a developer running the consumer from a terminal sees the
// output.

const RING_CAPACITY = 128;

// Named export the loader picks up via `findMethod` — the WIT
// `write: func(level: level, message: string)` becomes a plain
// two-arg JS function. The adapter checks arity + level enum +
// string type before dispatch, so we do not re-validate inside.
export function write(level, message) {
    writeLog(level, message);
}

// Direct-invocation helper for callers that want to append a log
// line without going through the adapter (a test that seeds the
// buffer, an in-process fast path). The exported adapter's `write`
// delegates here so both paths end up in the same ring buffer.
export function writeLog(level, message) {
    const entry = { level, message, at: Date.now() };
    ringBuffer.push(entry);
    if (ringBuffer.length > RING_CAPACITY) {
        ringBuffer.shift();
    }
    const method = CONSOLE_METHOD[level];
    if (method !== undefined) {
        // eslint-disable-next-line no-console
        console[method](`[${level}] ${message}`);
    }
}

// Factory the D-019 §Decision property 3 loader flow will call
// once per instantiation. Phase-1 does not pass a real capability
// context in — `context` is a placeholder for the Phase-2 worker
// harness's capability-injected surface. The current implementation
// simply returns the module's exports so the caller can invoke
// `write` through either the returned object or the module's own
// named exports.
export function createExtension(_context) {
    return { write, writeLog, buffer: ringBuffer };
}

export const ringBuffer = [];

const CONSOLE_METHOD = Object.freeze({
    debug: "debug",
    info: "info",
    warning: "warn",
    error: "error",
});

// Interface-named namespace export for the D-019 Phase-3
// portable-wasm build. `@bytecodealliance/componentize-js` inspects
// the JS module for an object export whose name matches the
// interface it must satisfy — the `wasmos:log/log-implementer`
// world exports the `log` interface, so componentize-js looks for
// an `export const log = { ... }` here. The trusted-realm +
// worker paths keep working: `@wasmos/host-component`'s adapter
// finds the top-level `write` first via `findMethod`, so this
// namespace is additive rather than a replacement.
export const log = {
    write,
};
