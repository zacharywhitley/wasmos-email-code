// D-019 cross-worker capability-granting worked example (shipped
// 2026-08-07) — the JS module implementing
// `wasmos:log/log-with-audit@0.1.0`. Sibling to `extension.mjs`
// (which implements the plain `log-implementer` world); this
// variant IMPORTS the `wasmos:log/audit-sink@0.1.0` interface so
// every write on the extension calls BACK through the parent-
// granted audit sink.
//
// The extension is intentionally structured around
// `createExtension(context)` — the D-019 worker dispatcher passes
// the granted capabilities as `context.capabilities` at bootstrap.
// A factoryless shape (bare `export function write(...)`) could
// reach the same context via
// `getWorkerCapabilities()` from
// `@wasmos/host-component/worker/context`; both styles are
// supported by the harness, and the choice is only about which
// authoring style fits the extension's shape.

const RING_CAPACITY = 128;
const AUDIT_INTERFACE = "wasmos:log/audit-sink@0.1.0";

// The ring buffer + console-mirror discipline mirrors the sibling
// non-audit extension so the two examples share a mental model.
// The audit call is the ONLY additional side effect — everything
// else is a strict superset of the plain log-implementer flow.
export const ringBuffer = [];

const CONSOLE_METHOD = Object.freeze({
    debug: "debug",
    info: "info",
    warning: "warn",
    error: "error",
});

/**
 * Factory the D-019 worker dispatcher invokes at bootstrap. The
 * returned object is what the adapter validates against the world
 * (`log-with-audit` exports `log`, so `write` must be present with
 * arity 2 + the log-world validators). The captured `context`
 * gives the extension its granted-capability surface — closing
 * over it lets `write` reach `context.capabilities[AUDIT_INTERFACE]`
 * without a per-call context lookup.
 */
export function createExtension(context) {
    // Fail loudly at bootstrap if the audit sink capability wasn't
    // granted — a missing capability would otherwise surface as
    // `undefined.sink is not a function` at first write, which is
    // a worse failure than "your grants map did not include X".
    const auditCap = context?.capabilities?.[AUDIT_INTERFACE];
    if (auditCap === undefined || typeof auditCap.sink !== "function") {
        throw new Error(
            `extension-audit: no ${AUDIT_INTERFACE} capability granted — ` +
                "pass it via loadHostComponent({ grants: new Map([...]) }).",
        );
    }

    // `write` returns a Promise because the audit sink call is
    // Promise-shaped (the reverse-invoke crosses postMessage). The
    // adapter accepts either sync or async returns; the caller on
    // the parent side awaits either way (the worker proxy's invoke
    // returns a Promise regardless).
    async function write(level, message) {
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
        // Reverse-invoke: the sink call crosses postMessage back
        // to the parent's granted adapter. Await so a failing sink
        // rejects the write — the D-015 audit-shape contract says
        // an audit sink failure is not silently swallowed.
        await auditCap.sink(`[${level}] ${message}`);
    }

    // Expose the ring buffer for parity with the sibling extension
    // — a test that wants to poke the internal state directly can
    // do so without going through the WIT surface. The adapter
    // only validates `write`; other fields on the returned object
    // are ignored.
    return { write, buffer: ringBuffer };
}
