// Page side of the JSPI-in-SharedWorker probe (PLAN.md §14.1 Gate 1).
//
// Spawns the worker as a module SharedWorker, awaits its report
// via MessagePort, and mirrors the report into the DOM so Playwright
// can assert on it.

const resultEl = document.getElementById("result");
const write = (obj) => {
    resultEl.textContent = JSON.stringify(obj, null, 2);
    document.documentElement.setAttribute("data-probe-done", "");
};

try {
    const worker = new SharedWorker(new URL("./worker.mjs", import.meta.url), {
        type: "module",
        name: "jspi-sw-probe",
    });
    worker.port.start();
    worker.port.onmessage = (evt) => {
        write(evt.data);
    };
    // Ask the worker to run the probe.
    worker.port.postMessage({ op: "probe" });
} catch (err) {
    write({ ok: false, error: `spawn failed: ${err && err.message ? err.message : err}` });
}
