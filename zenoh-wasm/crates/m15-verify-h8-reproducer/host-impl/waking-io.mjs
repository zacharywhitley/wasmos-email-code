// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 15-verify-wake — JS impl of fake:host/waking-io.
//
// Wired via `jco transpile --map` (same shape as blocking-io.mjs).
// Under `--async-mode jspi --async-imports 'fake:host/waking-io@0.1.0#recv-with-wake'`
// each call to `recvWithWake` becomes a WebAssembly.Suspending call
// from the guest — the guest's wasm task stack JSPI-suspends until
// the Promise returned here resolves.
//
// The trick under test: instead of the Promise resolving only when
// the "real" message arrives (variant-h8's blocking-io behaviour),
// this impl resolves the Promise EITHER when the wake interval fires
// OR when the real deadline is up, whichever is sooner. Sentinel
// resolutions return 0; real resolutions return 42. The guest sees
// each JSPI resume as a scheduling opportunity for tokio's wheel.

const WAKE_INTERVAL_MS = 800;

// Persist across calls so successive `recv-with-wake(5000)` invocations
// count down from the FIRST call's deadline. Reset once the real
// message fires so a subsequent test (or looped guest) can restart.
let realMessageDeadline = null;
let callCount = 0;

export async function recvWithWake(delayMs) {
    callCount += 1;
    const callIdx = callCount;
    if (realMessageDeadline === null) {
        realMessageDeadline = Date.now() + delayMs;
        console.error(
            `[host] waking-io.recvWithWake(${delayMs}) call #${callIdx}: ` +
            `first call, deadline set to +${delayMs}ms`
        );
    }
    const now = Date.now();
    const timeUntilReal = realMessageDeadline - now;

    if (timeUntilReal <= 0) {
        const total = Date.now() - (realMessageDeadline - delayMs);
        console.error(
            `[host] waking-io.recvWithWake call #${callIdx}: ` +
            `deadline already elapsed; returning real message 42 (total ${total}ms)`
        );
        realMessageDeadline = null;
        return 42;
    }

    // Sleep the shorter of the wake interval or the remaining real
    // deadline. That way the last sentinel-or-real firing is aligned
    // to the real deadline exactly, not overshot by up to a full
    // wake window.
    const wakeTime = Math.min(WAKE_INTERVAL_MS, timeUntilReal);
    await new Promise((r) => setTimeout(r, wakeTime));

    if (Date.now() >= realMessageDeadline) {
        const total = Date.now() - (realMessageDeadline - delayMs);
        console.error(
            `[host] waking-io.recvWithWake call #${callIdx}: ` +
            `deadline reached; returning real message 42 (total ${total}ms)`
        );
        realMessageDeadline = null;
        return 42;
    }
    console.error(
        `[host] waking-io.recvWithWake call #${callIdx}: ` +
        `wake sentinel after ${wakeTime}ms ` +
        `(${realMessageDeadline - Date.now()}ms remain to real)`
    );
    return 0;
}
