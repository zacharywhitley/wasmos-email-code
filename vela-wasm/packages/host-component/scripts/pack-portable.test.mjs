// Sanity tests for the D-019 Phase-3 pack-portable script. The
// script's real job is to invoke @bytecodealliance/componentize-js,
// which is an optional peer dependency the repo does NOT install by
// default (it pulls a 42 MB SpiderMonkey embedding). These tests
// therefore cover:
//   - the helper functions (world-name extraction, componentize-js
//     absence handling) directly
//   - end-to-end runs of `main()` that fail cleanly with a
//     documented remediation message when componentize-js is
//     unavailable or the manifest is malformed
//
// A test that exercises the successful componentize-js path is out
// of scope here; the loader tests already prove the loader consumes
// the emitted manifest correctly.

import { describe, expect, it, beforeEach, afterEach } from "vitest";
import { mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
    extractWorldName,
    loadComponentizeJs,
    locateWitJsBindgen,
    maybeEmitRuntimeGuestBindings,
    main,
} from "./pack-portable.mjs";

let tmp;

beforeEach(() => {
    tmp = mkdtempSync(join(tmpdir(), "pack-portable-"));
});

afterEach(() => {
    rmSync(tmp, { recursive: true, force: true });
});

describe("extractWorldName", () => {
    it("strips the package prefix and the @version suffix", () => {
        expect(extractWorldName("wasmos:log/log-implementer@0.1.0")).toBe(
            "log-implementer",
        );
    });

    it("handles a world without an interface path", () => {
        expect(extractWorldName("bare-world")).toBe("bare-world");
    });

    it("handles a world without a version", () => {
        expect(extractWorldName("wasmos:log/log-implementer")).toBe(
            "log-implementer",
        );
    });
});

describe("loadComponentizeJs", () => {
    it("exits 1 with a targeted install message when the package is absent", async () => {
        // componentize-js is intentionally NOT in the workspace's
        // devDependencies, so this import fails with a "cannot find
        // package" error. The script must catch that and surface
        // the exact `pnpm add -D ...` remediation.
        const exitCodes = [];
        const consoleErrors = [];
        const prevExit = process.exit;
        const prevConsoleError = console.error;
        // @ts-expect-error monkey-patched signature narrower than
        // process.exit's real overload
        process.exit = (code) => {
            exitCodes.push(code);
            throw new Error(`__test_exit_${code}`);
        };
        console.error = (msg) => consoleErrors.push(String(msg));
        try {
            await loadComponentizeJs();
        } catch (err) {
            expect(err.message).toBe("__test_exit_1");
        } finally {
            process.exit = prevExit;
            console.error = prevConsoleError;
        }
        expect(exitCodes).toEqual([1]);
        const joined = consoleErrors.join("\n");
        expect(joined).toMatch(/@bytecodealliance\/componentize-js/);
        expect(joined).toMatch(/pnpm add -D @bytecodealliance\/componentize-js/);
    });
});

describe("main — manifest validation failures", () => {
    async function runAndCaptureExit(argv) {
        const exitCodes = [];
        const consoleErrors = [];
        const prevExit = process.exit;
        const prevConsoleError = console.error;
        const prevConsoleLog = console.log;
        // @ts-expect-error see above
        process.exit = (code) => {
            exitCodes.push(code);
            throw new Error(`__test_exit_${code}`);
        };
        console.error = (msg) => consoleErrors.push(String(msg));
        console.log = () => {};
        try {
            await main(argv);
        } catch (err) {
            if (!/__test_exit_/.test(err.message)) throw err;
        } finally {
            process.exit = prevExit;
            console.error = prevConsoleError;
            console.log = prevConsoleLog;
        }
        return { exitCodes, consoleErrors };
    }

    it("exits 2 when the manifest file is missing", async () => {
        const { exitCodes, consoleErrors } = await runAndCaptureExit([
            join(tmp, "nonexistent.json"),
        ]);
        expect(exitCodes).toEqual([2]);
        expect(consoleErrors.join("\n")).toMatch(/cannot read manifest/);
    });

    it("exits 2 when the manifest is not JSON", async () => {
        const path = join(tmp, "wasmos-extension.json");
        writeFileSync(path, "not-json");
        const { exitCodes, consoleErrors } = await runAndCaptureExit([path]);
        expect(exitCodes).toEqual([2]);
        expect(consoleErrors.join("\n")).toMatch(/not valid JSON/);
    });

    it("exits 2 when the manifest declares non-portable isolation", async () => {
        const path = join(tmp, "wasmos-extension.json");
        writeFileSync(
            path,
            JSON.stringify({
                isolation: "trusted-realm",
                entrypoint: "./ext.mjs",
                world: "wasmos:log/log-implementer@0.1.0",
                portable: { wit: "./wit" },
            }),
        );
        const { exitCodes, consoleErrors } = await runAndCaptureExit([path]);
        expect(exitCodes).toEqual([2]);
        expect(consoleErrors.join("\n")).toMatch(/expected "portable-wasm"/);
    });

    it("exits 2 when portable.wit is missing", async () => {
        const path = join(tmp, "wasmos-extension.json");
        writeFileSync(
            path,
            JSON.stringify({
                isolation: "portable-wasm",
                entrypoint: "./ext.mjs",
                world: "wasmos:log/log-implementer@0.1.0",
            }),
        );
        const { exitCodes, consoleErrors } = await runAndCaptureExit([path]);
        expect(exitCodes).toEqual([2]);
        expect(consoleErrors.join("\n")).toMatch(/portable\.wit/);
    });
});

// W2: wit-js-bindgen integration — the pack script emits runtime-
// guest bindings alongside the wasm when the binary is available.
describe("locateWitJsBindgen", () => {
    it("returns undefined when WIT_JS_BINDGEN=''", async () => {
        const prev = process.env.WIT_JS_BINDGEN;
        process.env.WIT_JS_BINDGEN = "";
        try {
            const path = await locateWitJsBindgen();
            expect(path).toBeUndefined();
        } finally {
            if (prev === undefined) delete process.env.WIT_JS_BINDGEN;
            else process.env.WIT_JS_BINDGEN = prev;
        }
    });

    it("returns undefined when WIT_JS_BINDGEN points at a nonexistent path", async () => {
        const prev = process.env.WIT_JS_BINDGEN;
        process.env.WIT_JS_BINDGEN = "/nonexistent/path/to/wit-js-bindgen";
        try {
            const path = await locateWitJsBindgen();
            expect(path).toBeUndefined();
        } finally {
            if (prev === undefined) delete process.env.WIT_JS_BINDGEN;
            else process.env.WIT_JS_BINDGEN = prev;
        }
    });
});

describe("maybeEmitRuntimeGuestBindings", () => {
    it("returns undefined (soft skip) when the bindgen binary is unavailable", async () => {
        const prev = process.env.WIT_JS_BINDGEN;
        // Force the soft-skip branch — no bindgen anywhere.
        process.env.WIT_JS_BINDGEN = "";
        try {
            const outputPath = join(tmp, "dist/ext.component.wasm");
            const rel = await maybeEmitRuntimeGuestBindings({
                outputPath,
                manifestDir: tmp,
                worldName: "log-implementer",
            });
            expect(rel).toBeUndefined();
        } finally {
            if (prev === undefined) delete process.env.WIT_JS_BINDGEN;
            else process.env.WIT_JS_BINDGEN = prev;
        }
    });
});
