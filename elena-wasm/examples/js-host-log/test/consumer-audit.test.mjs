import { describe, expect, it } from "vitest";
import { main } from "../consumer-audit.mjs";

// D-019 cross-worker capability-granting e2e — proves the full
// round-trip through a real Node worker thread:
//
// - loader builds the worker + forwards the audit-sink grant
//   descriptor through the WorkerBootstrap frame
// - dispatcher inside the worker exposes the granted capability
//   via createExtension(context)
// - extension calls context.capabilities["wasmos:log/audit-sink@0.1.0"].sink
//   on every write; each call posts an invoke-parent reverse frame
// - parent-side proxy routes each reverse-invoke to the granted
//   adapter, which appends to the audit array
// - four writes produce four ring-buffer entries AND four audit
//   entries in the same order — proving the reverse-invoke wire
//   and correlation work under contiguous back-pressure

describe("js-host-log cross-worker capability-granting worked example", () => {
    it(
        "round-trips four invokes AND four reverse-invokes across a real node worker_threads boundary",
        { timeout: 15_000 },
        async () => {
            const result = await main();
            // All four writes returned void (log.write's WIT
            // signature is fire-and-forget) — the extension's
            // internal `await auditCap.sink(...)` returns void
            // and `write` returns void.
            expect(result.returns).toEqual([
                undefined,
                undefined,
                undefined,
                undefined,
            ]);
            // Every one of the four writes reversed through to
            // the granted audit sink — same order, same rendering
            // as `[${level}] ${message}`.
            expect(result.audit).toEqual([
                "[debug] hello at debug (audit)",
                "[info] hello at info (audit)",
                "[warning] hello at warning (audit)",
                "[error] hello at error (audit)",
            ]);
        },
    );
});
