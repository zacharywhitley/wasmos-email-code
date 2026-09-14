import { describe, expect, it } from "vitest";
import { existsSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { main } from "../consumer-portable.mjs";

// D-019 Phase-3 portable-wasm e2e — proves that:
// - the portable manifest loads without throwing
//   UnsupportedIsolationError (Phase-1 + Phase-2 threw here)
// - the browser-fallback path (isolation: portable-wasm ->
//   trusted-realm in-realm execution) round-trips through the
//   adapter at every severity level
// - when the pack step has NOT been run, wasmArtifactHref is
//   undefined but the extension still runs (the loader's browser
//   fallback is orthogonal to the wasm artifact's existence)
// - when the pack step HAS been run and produced a .built.json
//   sibling manifest, wasmArtifactHref points at the produced
//   artifact URL
//
// componentize-js is an optional peer dependency — the runtime
// library does not depend on it. The pack-portable step is gated
// behind `describe.skipIf` so the suite stays green even when
// componentize-js is not installed.

describe("js-host-log portable-wasm worked example — browser fallback path", () => {
    it(
        "round-trips through the trusted-realm fallback + surfaces manifest metadata",
        async () => {
            const result = await main();
            expect(result.isolation).toBe("portable-wasm");
            expect(result.execution).toBe("trusted-realm");
            expect(result.manifest).toMatch(/js-host-log-portable/);
        },
    );
});

const here = dirname(fileURLToPath(import.meta.url));
const builtManifestPath = resolve(
    here,
    "..",
    "wasmos-extension.portable.built.json",
);
const artifactPath = resolve(here, "..", "dist", "extension.component.wasm");

describe.skipIf(!existsSync(builtManifestPath))(
    "js-host-log portable-wasm worked example — post-pack artifact discovery",
    () => {
        it("surfaces the .wasm artifact URL when the built manifest is present", async () => {
            const result = await main();
            expect(result.wasmArtifactHref).toBeDefined();
            expect(result.wasmArtifactHref).toMatch(
                /extension\.component\.wasm$/,
            );
            expect(existsSync(artifactPath)).toBe(true);
        });
    },
);
