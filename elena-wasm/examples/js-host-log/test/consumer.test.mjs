import { describe, expect, it } from "vitest";
import { main } from "../consumer.mjs";

describe("js-host-log worked example", () => {
    it("runs end-to-end and produces the four expected ring-buffer entries", async () => {
        const buffer = await main();
        expect(buffer.length).toBe(4);
        expect(buffer.map((e) => e.level)).toEqual([
            "debug",
            "info",
            "warning",
            "error",
        ]);
        expect(buffer.map((e) => e.message)).toEqual([
            "hello at debug",
            "hello at info",
            "hello at warning",
            "hello at error",
        ]);
        // Every entry got timestamped by the extension's writeLog
        // — a smoke check that the direct-write helper was actually
        // reached (adapter → module.write → writeLog → push).
        for (const entry of buffer) {
            expect(typeof entry.at).toBe("number");
            expect(entry.at).toBeGreaterThan(0);
        }
    });
});
