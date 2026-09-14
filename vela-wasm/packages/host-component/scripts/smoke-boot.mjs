#!/usr/bin/env node
// W2 (2026-08-10) Node-based smoke boot for the portable-wasm runtime-
// guest wire path in `@wasmos/host-component`.
//
// Loads a packed portable-wasm extension end-to-end via `loadHostComponent`
// (which now uses the runtime-guest lane when the manifest is packed —
// artifact + bindings both populated), invokes the exported interface's
// first method, and reports the outcome.
//
// Mirrors `packages/dataset-ducklink/scripts/smoke-boot.mjs` — the two
// exist so the runtime-guest wire path can be exercised outside a
// browser without spinning up Vite. Boots the same code path the
// browser loader takes.
//
// # Usage
//
// From this package:
//   node scripts/smoke-boot.mjs [manifestPath]
//
// Defaults to `../../examples/js-host-log/wasmos-extension.portable.built.json`
// — the pack script's output for the example log-implementer extension.
// A different portable-wasm manifest works too:
//   node scripts/smoke-boot.mjs /path/to/wasmos-extension.built.json
//
// # Prerequisites
//
// The manifest must be PACKED — pack:portable must have been run against
// it so `portable.artifact` + `portable.bindings` are both populated.
// Pack it with:
//
//   cd examples/js-host-log
//   pnpm add -D @bytecodealliance/componentize-js  # 42 MB SpiderMonkey embedding
//   pnpm pack:portable
//
// # Known blocker (2026-08-10)
//
// componentize-js output currently traps the wasm-cm runtime-guest with:
//
//   guest err tag=2 trap=0
//   msg=unsupported feature at this milestone: value type references
//   type index N which is outside the outer component's type space...
//
// This is the third cross-scope Ref bug in wasm-cm's marshal walkers
// (see `docs/vela-wasmos-browser-runtime.md` W2 row context). Two
// walker bugs are fixed as of wasm-cm main tip `374c4ba`; the third at
// `type_needs_memory_ref` (`lib.rs:11573`) needs a scope-threading
// refactor — separate landing. Until then this smoke fails at
// `instantiateWithImports`; the loader REWIRE is proven by the vitest
// suite driving the whole pipeline against a stub driver + fake
// bindings module.
//
// Exit codes (contract with scripts/run-smokes.sh):
//   0  — reached `write -> ok` and printed `[smoke] OK`.
//   1  — unexpected exception outside the classified failure sites.
//   3  — hit the known wasm-cm cross-scope Ref walker blocker at
//        `instantiateWithImports`. Distinct code so the smoke wrapper
//        can surface it as a persistent regression rather than a novel
//        break.
//   4  — packed adapter exposes no methods to invoke.
//   5  — the first-method invoke() failed.
//   77 — SKIPPED: the packed portable-wasm manifest is not present on
//        disk. POSIX-style skip code; the smoke wrapper treats 77 as
//        neither pass nor fail. Run `pnpm pack:portable` in
//        examples/js-host-log/ to produce the manifest.

import { existsSync } from "node:fs";
import { pathToFileURL, fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import {
    loadHostComponent,
    PortableWasmBootError,
} from "@wasmos/host-component";

const HERE = dirname(fileURLToPath(import.meta.url));
const DEFAULT_MANIFEST = resolve(
    HERE,
    "../../../examples/js-host-log/wasmos-extension.portable.built.json",
);

async function main(argv) {
    const manifestPath = resolve(argv[0] ?? DEFAULT_MANIFEST);
    if (!existsSync(manifestPath)) {
        console.error(
            `[smoke] SKIP: packed manifest not found at ${manifestPath}`,
        );
        console.error(
            `[smoke] run \`pnpm pack:portable\` in examples/js-host-log/ to produce it.`,
        );
        process.exit(77);
    }
    const manifestUrl = pathToFileURL(manifestPath).href;
    const entrypointBase = pathToFileURL(`${dirname(manifestPath)}/`).href;
    console.log(`[smoke] loading portable-wasm host component`);
    console.log(`[smoke]   manifest        ${manifestPath}`);
    console.log(`[smoke]   entrypointBase  ${entrypointBase}`);

    let component;
    try {
        component = await loadHostComponent(manifestUrl, entrypointBase);
    } catch (err) {
        if (err instanceof PortableWasmBootError) {
            console.error(`[smoke] PortableWasmBootError: ${err.detail}`);
            // The known wasm-cm cross-scope Ref bug (walker refactor
            // territory). Fingerprint the surface so a future run
            // can tell whether the blocker moved.
            if (
                /outside the outer component's type space/.test(err.detail) ||
                /recursive value type at TypeIdx/.test(err.detail) ||
                /cross-scope projection/.test(err.detail)
            ) {
                console.error(
                    `[smoke] BLOCKED at wasm-cm cross-scope Ref walker (third bug — separate landing).`,
                );
                console.error(
                    `[smoke] The REWIRE itself is proven — the loader ran the full runtime-guest`,
                );
                console.error(
                    `[smoke] pipeline (parse → registerHostProviders → instantiateWithImports)`,
                );
                console.error(
                    `[smoke] and the trap surfaced from wasm-cm, not from the loader wiring.`,
                );
                process.exit(3);
            }
        }
        throw err;
    }

    console.log(`[smoke] load OK`);
    console.log(`[smoke]   implementation  ${JSON.stringify(component.implementation)}`);
    console.log(`[smoke]   adapter.world   ${component.adapter.world}`);
    console.log(`[smoke]   adapter.iface   ${component.adapter.interfaceId}`);
    console.log(
        `[smoke]   adapter.methods ${Object.keys(component.adapter.methods).join(", ")}`,
    );
    console.log(`[smoke]   wasmArtifact    ${component.wasmArtifact?.href ?? "<none>"}`);

    // Invoke the first method on the adapter, using sensible defaults
    // for the log-implementer shape (`write(level, message)`). If the
    // adapter is a different world, this may fail — that's fine, the
    // smoke's job is to prove the pipeline runs.
    const firstMethod = Object.keys(component.adapter.methods)[0];
    if (firstMethod === undefined) {
        console.error(`[smoke] adapter exposes no methods — cannot smoke`);
        process.exit(4);
    }
    console.log(`[smoke] invoking ${firstMethod}("info", "smoke says hi")…`);
    try {
        // `invoke` returns `unknown` — under JSPI (Node 22+ default,
        // Chrome 137+) the emitter's method is async, so the result is
        // a Promise; awaiting is a no-op for the sync fallback.
        await component.adapter.invoke(firstMethod, ["info", "smoke says hi"]);
        console.log(`[smoke] ${firstMethod} -> ok`);
    } catch (err) {
        console.error(
            `[smoke] invoke failed: ${err instanceof Error ? err.message : String(err)}`,
        );
        process.exit(5);
    }

    console.log(`[smoke] OK`);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
    main(process.argv.slice(2)).catch((err) => {
        console.error(err);
        process.exit(1);
    });
}

export { main };
