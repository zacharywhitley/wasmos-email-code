#!/usr/bin/env node
// D-019 Phase-3 + W2 pack script — invokes `@bytecodealliance/componentize-js`
// to produce a `.wasm` component from a JS extension + its WIT world,
// then (if `wit-js-bindgen` is available) runs the emitter in
// `--role runtime-guest` mode against the produced wasm to emit the
// runtime-guest bindings module the loader consumes. Finally emits a
// sibling manifest with `portable.artifact` + `portable.bindings`
// populated so a browser-realm loader (via `@wasmos/host-component`'s
// runtime-guest lane, W2) can instantiate the wasm without re-running
// the build.
//
// componentize-js is an OPTIONAL peer dependency. The runtime library
// (`@wasmos/host-component`) does not depend on it. Only THIS script
// needs it, and only when an extension author actually wants to ship
// a wasm sidecar.
//
// wit-js-bindgen is ALSO optional. If missing, the script writes just
// the wasm (matching the pre-W2 behaviour) and skips the bindings
// emit — the loader then takes the legacy browser-fallback lane
// (trusted-realm or worker). To emit bindings, install / build
// wit-js-bindgen (https://github.com/tegmentum/wit-js-bindgen) and
// point `WIT_JS_BINDGEN` at the built binary.
//
// Usage:
//   node pack-portable.mjs [manifest-path]
//
// `manifest-path` defaults to `./wasmos-extension.json` in the cwd.
// The manifest must declare:
//   {
//     "isolation": "portable-wasm",
//     "entrypoint": "./ext.mjs",
//     "world": "wasmos:log/log-implementer@0.1.0",
//     "portable": {
//       "wit": "./wit",                     // WIT source dir or file
//       "output": "./dist/ext.component.wasm" // optional, has default
//     }
//   }
//
// Env vars:
//   WIT_JS_BINDGEN                  — path to the wit-js-bindgen
//                                     binary (default: search PATH +
//                                     ~/git/wit-js-bindgen/target/release/).
//                                     Set to the empty string to skip
//                                     the bindings emit explicitly.
//
// Exit codes:
//   0  — success. The .wasm was written to portable.output; when
//        wit-js-bindgen is available, a bindings module was written
//        alongside as `<world>.runtime-guest.mjs`; a sibling manifest
//        (basename + ".built.json") was emitted with
//        `portable.artifact` (and, when available, `portable.bindings`)
//        populated.
//   1  — componentize-js not installed. Message names the exact
//        `npm install -D @bytecodealliance/componentize-js` command
//        to run.
//   2  — manifest missing / malformed / not portable-wasm.
//   3  — componentize-js threw during the build. Stderr is
//        forwarded verbatim so the caller can diagnose.
//   4  — wit-js-bindgen failed while emitting runtime-guest bindings.
//        Stderr is forwarded verbatim.

import { readFile, writeFile, mkdir, rename, stat } from "node:fs/promises";
import { dirname, resolve, basename } from "node:path";
import { pathToFileURL } from "node:url";
import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";

const DEFAULT_OUTPUT = "dist/extension.component.wasm";

async function main(argv) {
    const manifestPath = resolve(argv[0] ?? "./wasmos-extension.json");
    const manifest = await readManifest(manifestPath);
    validatePortableManifest(manifest, manifestPath);

    const manifestDir = dirname(manifestPath);
    const witPath = resolve(manifestDir, manifest.portable.wit);
    const entrypointPath = resolve(manifestDir, manifest.entrypoint);
    const outputRel = manifest.portable.output ?? DEFAULT_OUTPUT;
    const outputPath = resolve(manifestDir, outputRel);

    for (const [label, p] of [
        ["portable.wit", witPath],
        ["entrypoint", entrypointPath],
    ]) {
        if (!existsSync(p)) {
            fail(2, `${label} does not exist: ${p}`);
        }
    }

    const worldName = extractWorldName(manifest.world);

    // eslint-disable-next-line no-console
    console.log(
        `[pack-portable] componentize-js:\n  entrypoint ${entrypointPath}\n  wit        ${witPath}\n  world      ${worldName}\n  output     ${outputPath}`,
    );

    // Resolve componentize-js starting from the manifest's own
    // node_modules — the extension package installs it as an
    // optional peer dependency, not this scripts/ dir's package.
    const componentize = await loadComponentizeJs(manifestDir);

    let component;
    try {
        const source = await readFile(entrypointPath, "utf-8");
        // componentize-js's public API is `componentize(source, opts)`
        // returning `{ component, imports, exports }`. `source` is the
        // JS source string; `witPath` + `worldName` point at the WIT.
        const result = await componentize(source, {
            witPath,
            worldName,
            enableStdout: true,
        });
        component = result.component;
    } catch (err) {
        fail(
            3,
            `componentize-js failed while building ${entrypointPath}:\n${err instanceof Error ? (err.stack ?? err.message) : String(err)}`,
        );
    }

    await mkdir(dirname(outputPath), { recursive: true });
    await writeFile(outputPath, component);

    // W2: run wit-js-bindgen --role runtime-guest against the built
    // wasm to emit the bindings module the loader consumes. Gracefully
    // skip when the binary is not available so the pre-W2 sidecar
    // shape still works (browser-fallback lane).
    let bindingsRel;
    try {
        bindingsRel = await maybeEmitRuntimeGuestBindings({
            outputPath,
            manifestDir,
            worldName,
        });
    } catch (err) {
        // Fatal (exit 4) — surface the emitter's failure verbatim.
        // A missing bindgen binary is a soft skip inside the helper,
        // not a throw.
        fail(
            4,
            `wit-js-bindgen --role runtime-guest failed:\n${err instanceof Error ? (err.stack ?? err.message) : String(err)}`,
        );
    }

    const emittedManifestPath = resolve(
        manifestDir,
        `${basename(manifestPath, ".json")}.built.json`,
    );
    const artifactRel =
        outputRel.startsWith("./") || outputRel.startsWith("../")
            ? outputRel
            : `./${outputRel}`;
    const withArtifact = {
        ...manifest,
        portable: {
            ...manifest.portable,
            artifact: artifactRel,
            // Only include bindings when the bindgen step actually
            // produced a file — a manifest with `bindings: null` (or
            // similar) would fail the loader's strict schema check.
            ...(bindingsRel !== undefined ? { bindings: bindingsRel } : {}),
        },
    };
    await writeFile(
        emittedManifestPath,
        `${JSON.stringify(withArtifact, null, 2)}\n`,
    );

    // eslint-disable-next-line no-console
    console.log(
        `[pack-portable] wrote ${outputPath} (${component.byteLength} bytes)`,
    );
    if (bindingsRel !== undefined) {
        // eslint-disable-next-line no-console
        console.log(
            `[pack-portable] wrote runtime-guest bindings ${resolve(manifestDir, bindingsRel)}`,
        );
    }
    // eslint-disable-next-line no-console
    console.log(
        `[pack-portable] wrote ${emittedManifestPath} (manifest with portable.artifact${bindingsRel !== undefined ? " + portable.bindings" : ""})`,
    );
}

// Locate a wit-js-bindgen binary. Order of precedence:
//   1. $WIT_JS_BINDGEN — explicit override. Empty string = skip.
//   2. `wit-js-bindgen` on PATH.
//   3. ~/git/wit-js-bindgen/target/release/wit-js-bindgen — the
//      commonly-built location on developer machines.
// Returns the path if found + executable, or undefined otherwise.
async function locateWitJsBindgen() {
    const env = process.env.WIT_JS_BINDGEN;
    if (env !== undefined) {
        if (env === "") return undefined; // explicit skip
        if (existsSync(env)) return env;
        return undefined;
    }
    // `which`-like probe. Portable across mac / Linux via `command -v`.
    const which = spawnSync("bash", ["-lc", "command -v wit-js-bindgen"], {
        encoding: "utf-8",
    });
    if (which.status === 0) {
        const path = (which.stdout ?? "").trim();
        if (path.length > 0 && existsSync(path)) return path;
    }
    const home = process.env.HOME ?? "";
    const developer = resolve(
        home,
        "git/wit-js-bindgen/target/release/wit-js-bindgen",
    );
    if (existsSync(developer)) return developer;
    return undefined;
}

// Run wit-js-bindgen --role runtime-guest against the built wasm.
// Returns the manifest-relative path to the emitted bindings module,
// or undefined when the bindgen binary is not available (soft skip).
//
// When wit-js-bindgen extracts WIT from a built wasm component, the
// world inside is always named `root` regardless of what the source
// WIT called it (componentize-js flattens the world at build time).
// We therefore emit under `--world root`, then rename the produced
// `root.runtime-guest.mjs` to `<worldName>.runtime-guest.mjs` so the
// built manifest carries a stable, world-flavoured filename. Mirrors
// the ducklink `gen-ducklink` justfile recipe (see
// `justfile:110-133`).
async function maybeEmitRuntimeGuestBindings({
    outputPath,
    manifestDir,
    worldName,
}) {
    const bindgen = await locateWitJsBindgen();
    if (bindgen === undefined) {
        // eslint-disable-next-line no-console
        console.log(
            "[pack-portable] wit-js-bindgen not found (set WIT_JS_BINDGEN or " +
                "put the binary on PATH); skipping runtime-guest bindings emit — " +
                "@wasmos/host-component will fall back to the browser-fallback lane.",
        );
        return undefined;
    }
    // Emit next to the wasm so relative paths in the built manifest
    // stay short + intelligible.
    const outDir = dirname(outputPath);
    await mkdir(outDir, { recursive: true });
    // Extract world `root` — that's what the wasm carries. See the
    // note at the top of this function.
    const args = [
        outputPath,
        "--world",
        "root",
        "--role",
        "runtime-guest",
        "--out",
        outDir,
    ];
    // eslint-disable-next-line no-console
    console.log(
        `[pack-portable] wit-js-bindgen:\n  binary  ${bindgen}\n  args    ${args.join(" ")}`,
    );
    const res = spawnSync(bindgen, args, {
        cwd: manifestDir,
        encoding: "utf-8",
    });
    if (res.status !== 0) {
        throw new Error(
            `wit-js-bindgen exited ${res.status ?? "unknown"}:\n${res.stderr ?? ""}\n${res.stdout ?? ""}`,
        );
    }
    const rootMjs = resolve(outDir, "root.runtime-guest.mjs");
    const rootDts = resolve(outDir, "root.runtime-guest.d.ts");
    if (!existsSync(rootMjs)) {
        throw new Error(
            `wit-js-bindgen completed but ${rootMjs} does not exist — ` +
                `unexpected emit shape. Stdout: ${res.stdout ?? ""}`,
        );
    }
    const finalMjs = resolve(outDir, `${worldName}.runtime-guest.mjs`);
    const finalDts = resolve(outDir, `${worldName}.runtime-guest.d.mts`);
    // Rename to a stable world-flavoured filename so the built
    // manifest points at a name that survives wasm rebuilds.
    if (rootMjs !== finalMjs) {
        await rename(rootMjs, finalMjs);
    }
    if (existsSync(rootDts) && rootDts !== finalDts) {
        await rename(rootDts, finalDts);
    }
    // Manifest-relative + explicit `./` prefix so the loader's
    // resolveEntrypoint helper takes the URL-join branch.
    let rel = finalMjs.startsWith(manifestDir + "/")
        ? finalMjs.slice(manifestDir.length + 1)
        : finalMjs;
    if (!rel.startsWith("./") && !rel.startsWith("../")) rel = `./${rel}`;
    return rel;
}

async function readManifest(manifestPath) {
    let raw;
    try {
        raw = await readFile(manifestPath, "utf-8");
    } catch (err) {
        fail(
            2,
            `cannot read manifest at ${manifestPath}: ${err instanceof Error ? err.message : String(err)}`,
        );
    }
    try {
        return JSON.parse(raw);
    } catch (err) {
        fail(
            2,
            `manifest at ${manifestPath} is not valid JSON: ${err instanceof Error ? err.message : String(err)}`,
        );
    }
}

function validatePortableManifest(manifest, manifestPath) {
    if (typeof manifest !== "object" || manifest === null) {
        fail(2, `manifest at ${manifestPath} must be a JSON object`);
    }
    if (manifest.isolation !== "portable-wasm") {
        fail(
            2,
            `manifest at ${manifestPath} declares isolation: ${JSON.stringify(manifest.isolation)}, expected "portable-wasm" — nothing to pack`,
        );
    }
    if (typeof manifest.entrypoint !== "string") {
        fail(
            2,
            `manifest at ${manifestPath} is missing a string 'entrypoint' field`,
        );
    }
    if (typeof manifest.world !== "string") {
        fail(2, `manifest at ${manifestPath} is missing a string 'world' field`);
    }
    if (
        typeof manifest.portable !== "object" ||
        manifest.portable === null ||
        typeof manifest.portable.wit !== "string"
    ) {
        fail(
            2,
            `manifest at ${manifestPath} needs 'portable.wit' pointing at a WIT directory/file`,
        );
    }
}

// A world identifier is shaped `wasmos:log/log-implementer@0.1.0`.
// componentize-js's `worldName` wants the world name portion
// (`log-implementer`) — the interface path and version are inferred
// from the WIT source.
function extractWorldName(world) {
    const slash = world.lastIndexOf("/");
    const at = world.lastIndexOf("@");
    if (slash === -1) return at === -1 ? world : world.slice(0, at);
    return at === -1 ? world.slice(slash + 1) : world.slice(slash + 1, at);
}

async function loadComponentizeJs(fromDir) {
    // Resolve componentize-js against the extension package's own
    // node_modules. `import.meta.resolve` in Node 26 ignores its
    // `parent` argument for cross-directory lookups, and
    // `createRequire().resolve` cannot handle the ESM-only
    // `"exports"` field componentize-js's package.json declares.
    // The reliable path is to spawn a short-lived `node` subprocess
    // with cwd = manifest dir, let ITS `import.meta.resolve` walk
    // the correct node_modules tree, and print the resulting URL
    // to stdout. We then dynamic-import that URL back in this
    // process.
    let specifier = "@bytecodealliance/componentize-js";
    if (fromDir !== undefined) {
        const probe = spawnSync(
            process.execPath,
            [
                "--input-type=module",
                "-e",
                `try { process.stdout.write(import.meta.resolve('@bytecodealliance/componentize-js')); } catch (e) { process.stderr.write(e.code || e.message); process.exit(2); }`,
            ],
            { cwd: fromDir, encoding: "utf-8" },
        );
        if (probe.status === 2) {
            const stderr = probe.stderr ?? "";
            if (
                /ERR_MODULE_NOT_FOUND/.test(stderr) ||
                /Cannot find (module|package)/.test(stderr)
            ) {
                fail(1, componentizeAbsenceMessage());
            }
            fail(
                1,
                `failed to resolve @bytecodealliance/componentize-js: ${stderr.trim()}`,
            );
        }
        if (probe.status !== 0) {
            fail(
                1,
                `componentize-js resolver subprocess exited with status ${probe.status ?? "unknown"}: ${(probe.stderr ?? "").trim()}`,
            );
        }
        specifier = (probe.stdout ?? "").trim();
        if (!specifier.startsWith("file:")) {
            fail(
                1,
                `resolver returned an unexpected specifier for componentize-js: ${JSON.stringify(specifier)}`,
            );
        }
    }
    try {
        const mod = await import(specifier);
        // Historically `componentize` has been exported both as a
        // named export and as the default; accept whichever the
        // installed version exposes.
        const fn = mod.componentize ?? mod.default;
        if (typeof fn !== "function") {
            fail(
                1,
                `@bytecodealliance/componentize-js is installed but does not export a 'componentize' function — installed version may be incompatible`,
            );
        }
        return fn;
    } catch (err) {
        // Distinguish "package not installed" (the expected story if
        // the extension author has not opted in yet) from an actual
        // import error inside the installed package.
        const message = err instanceof Error ? err.message : String(err);
        if (
            /Cannot find package/.test(message) ||
            /ERR_MODULE_NOT_FOUND/.test(message)
        ) {
            fail(1, componentizeAbsenceMessage());
        }
        fail(
            1,
            `failed to import @bytecodealliance/componentize-js: ${message}`,
        );
    }
}

function componentizeAbsenceMessage() {
    return [
        `@bytecodealliance/componentize-js is not installed.`,
        ``,
        `To produce a portable-wasm artifact, install it as a dev dependency`,
        `in the extension package:`,
        ``,
        `    pnpm add -D @bytecodealliance/componentize-js`,
        ``,
        `Then re-run this script. The runtime library (@wasmos/host-component)`,
        `does NOT depend on componentize-js — only this pack step does. A`,
        `portable-wasm manifest still loads in a browser realm without it`,
        `(the JS source runs directly via the trusted-realm or worker adapter).`,
    ].join("\n");
}

function fail(code, message) {
    // eslint-disable-next-line no-console
    console.error(`[pack-portable] ${message}`);
    process.exit(code);
}

// Only auto-run when invoked directly (`node pack-portable.mjs ...`),
// not when a test imports the module.
if (
    process.argv[1] &&
    import.meta.url === pathToFileURL(process.argv[1]).href
) {
    main(process.argv.slice(2)).catch((err) => {
        // eslint-disable-next-line no-console
        console.error(err);
        process.exit(1);
    });
}

// Verify the file resolves in an ESM sanity check — silences the
// "unused import" lint on `stat` when the file is imported without
// running main().
void stat;

export {
    main,
    extractWorldName,
    loadComponentizeJs,
    locateWitJsBindgen,
    maybeEmitRuntimeGuestBindings,
};
