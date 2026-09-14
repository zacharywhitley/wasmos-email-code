import { describe, expect, it } from "vitest";
import { main } from "../consumer-worker.mjs";

// D-019 Phase-2 worker-mode e2e — proves the whole pipeline
// round-trips through a real `node:worker_threads` Worker:
// - loader constructs the worker from the Node bootstrap module
// - bootstrap posts `ready`; loader sends `bootstrap` frame
// - dispatcher inside the worker imports the extension, wraps it
//   with `createHostAdapter`, listens for `invoke` frames
// - proxy on the parent side posts four invokes across postMessage,
//   correlates the four replies back
// - proxy is disposed at the end so the worker exits and the test
//   process can shut down cleanly

describe("js-host-log worker-mode worked example", () => {
    it(
        "round-trips four invokes across a real node worker_threads boundary",
        { timeout: 15_000 },
        async () => {
            const result = await main();
            expect(result.execution).toBe("worker");
            expect(result.returns).toEqual([
                undefined,
                undefined,
                undefined,
                undefined,
            ]);
        },
    );
});
