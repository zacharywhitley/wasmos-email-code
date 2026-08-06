// SharedWorker side of the JSPI-in-SharedWorker probe.
//
// Runs inside the SharedWorker global scope. Reports back to every
// connected port whether:
//   1. WebAssembly.Suspending / WebAssembly.promising are visible.
//   2. bootRuntimeGuest({ jspi: true }) can boot the wasm-cm
//      runtime-guest here — this is the load-bearing check because
//      the boot itself wraps `dispatch-host-callback` in
//      `WebAssembly.Suspending` and the outer `call_export` in
//      `WebAssembly.promising`; if either constructor is broken in
//      SharedWorker scope the boot will throw.
//   3. A callExport round-trip through the counter component's
//      `list-instances` top-level export succeeds — routes through the
//      same suspending host-call chain the in-page transport uses. If
//      any layer in the promising→Suspending chain breaks under
//      SharedWorker scope, this call surfaces it.
//   4. The sync fallback path also boots — the plan asks for a
//      degraded-mode read even when JSPI is fine, so a "JSPI is
//      unavailable" scenario would still know the fallback is real.
//
// The report shape is stable — the browser spec asserts on it.

import { bootAndLoad, encodeFrame, decodeFrame } from "@wasmos/sdk";
import { bootRuntimeGuest, jspiAvailable } from "@tegmentum/wasmos-browser";

const INTERFACE = "wasmos:ui/reactive-view@0.1.0";

const ports = new Set();

async function fetchBytes(url) {
    const res = await fetch(url);
    if (!res.ok) throw new Error(`fetch ${url}: ${res.status}`);
    return new Uint8Array(await res.arrayBuffer());
}

async function runProbe() {
    const report = {
        capability: {
            hasSuspending: typeof WebAssembly.Suspending === "function",
            hasPromising: typeof WebAssembly.promising === "function",
            jspiAvailable: jspiAvailable(),
        },
        syncBoot: null,
        jspiBoot: null,
        suspendingCallExport: null,
        overall: null,
    };

    let runtimeGuestBytes;
    try {
        runtimeGuestBytes = await fetchBytes("/runtime-guest.wasm");
    } catch (err) {
        report.overall = "hard-block-fetch-failed";
        report.error = String(err && err.message ? err.message : err);
        return report;
    }

    // Sync fallback always tested — the plan asks explicitly whether
    // the fallback is complete enough to be a real workload path.
    try {
        const bootSync = await bootRuntimeGuest(runtimeGuestBytes, { jspi: false });
        report.syncBoot = { ok: true, driverJspi: bootSync.driver.jspi };
    } catch (err) {
        report.syncBoot = { ok: false, error: String(err && err.message ? err.message : err) };
    }

    if (!report.capability.hasSuspending || !report.capability.hasPromising) {
        report.overall = report.syncBoot.ok
            ? "jspi-unavailable-sync-fallback-ok"
            : "hard-block-no-jspi-no-sync";
        return report;
    }

    // JSPI probe: boot the runtime-guest with jspi enabled. Exercises
    // the Suspending-wrap of dispatch-host-callback and the promising-
    // wrap of call_export inside SharedWorker scope.
    try {
        const bootJspi = await bootRuntimeGuest(runtimeGuestBytes, { jspi: true });
        report.jspiBoot = { ok: true, driverJspi: bootJspi.driver.jspi };
    } catch (err) {
        report.jspiBoot = { ok: false, error: String(err && err.message ? err.message : err) };
        report.overall = report.syncBoot.ok
            ? "jspi-blocked-sync-fallback-ok"
            : "hard-block";
        return report;
    }

    // Full round-trip through a suspending export. The counter's
    // `list-instances` top-level export routes through the JSPI-
    // wrapped host-call chain — this is the same code path that
    // will carry every `command()` under a SharedWorker capsule
    // host.
    let componentBytes;
    try {
        componentBytes = await fetchBytes("/components/counter.component.wasm");
    } catch (err) {
        report.suspendingCallExport = {
            ok: false,
            phase: "fetch-component",
            error: String(err && err.message ? err.message : err),
        };
        report.overall = "jspi-boot-ok-component-fetch-failed";
        return report;
    }

    try {
        const { live } = await bootAndLoad({
            runtimeGuestBytes,
            componentBytes,
            interfaceName: INTERFACE,
        });
        const raw = await live.callTopLevel("list-instances", encodeFrame([]));
        const decoded = decodeFrame(raw);
        // list-instances returns list<string>; the empty registry
        // shape is `[{ tag: "list", items: [] }]`.
        const ok = Array.isArray(decoded)
            && decoded.length === 1
            && decoded[0]?.tag === "list";
        report.suspendingCallExport = {
            ok,
            shape: decoded[0]?.tag ?? "unknown",
            items: ok ? decoded[0].items.length : -1,
        };
        report.overall = ok ? "jspi-in-shared-worker-ok" : "jspi-boot-ok-decoded-wrong-shape";
    } catch (err) {
        report.suspendingCallExport = {
            ok: false,
            error: String(err && err.message ? err.message : err),
        };
        report.overall = "jspi-boot-ok-callexport-broken";
    }
    return report;
}

// Cache the probe result — first port gets it, later ports get the
// same result without re-running the boot.
let cachedReport = null;
let inflightReport = null;
async function ensureReport() {
    if (cachedReport !== null) return cachedReport;
    if (inflightReport === null) inflightReport = runProbe();
    cachedReport = await inflightReport;
    return cachedReport;
}

self.onconnect = (evt) => {
    const port = evt.ports[0];
    ports.add(port);
    port.onmessage = async (msg) => {
        if (msg.data && msg.data.op === "probe") {
            try {
                const report = await ensureReport();
                port.postMessage(report);
            } catch (err) {
                port.postMessage({
                    overall: "probe-threw",
                    error: String(err && err.message ? err.message : err),
                });
            }
        }
    };
    port.start();
};
