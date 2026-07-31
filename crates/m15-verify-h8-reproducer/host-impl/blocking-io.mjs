// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 15-verify-h8 — JS impl of fake:host/blocking-io.
//
// jco's `--map 'fake:host/blocking-io=...'` at transpile time rewrites
// the transpiled component's `import { recv } from 'fake:host/blocking-io';`
// line to point at this module. jco expects a top-level named export
// per interface function (the M11 shape is different — `websocket.js`
// exports a `class Socket` because that interface has a resource).
//
// Under `--async-mode jspi --async-imports 'fake:host/blocking-io@0.1.0#recv'`,
// jco wraps the `recv` binding in `WebAssembly.Suspending`, so the
// Promise returned here causes the guest's wasm task stack to
// JSPI-suspend for `delayMs`. This is the same shape upstream Zenoh's
// `websocket.socket.recv` hits when its underlying WebSocket queue is
// empty — see docs/milestone-14-net-zruntime-pump.md §H8.

export async function recv(delayMs) {
    const t0 = performance.now();
    console.error(`[host] blocking-io.recv(${delayMs}) called at t=${t0.toFixed(1)}ms; awaiting setTimeout…`);
    await new Promise((resolve) => setTimeout(resolve, delayMs));
    const t1 = performance.now();
    console.error(`[host] blocking-io.recv resolving after ${(t1 - t0).toFixed(1)}ms`);
    return 42;
}
