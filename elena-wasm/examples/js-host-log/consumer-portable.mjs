// D-019 Phase-3 portable-wasm worked-example consumer.
//
// Parallel to `consumer.mjs` (trusted-realm) and `consumer-worker.mjs`
// (worker), but loads `wasmos-extension.portable.json` — isolation:
// "portable-wasm". The JS source runs in-realm on the browser side
// (that is the "browser fallback" leg of D-019 Phase-3 portable-wasm);
// the sibling `.wasm` artifact that `pnpm pack:portable` produces via
// componentize-js is what non-browser hosts (Wasmtime / WAMR / Nanos /
// a native WasmOS instance) consume. The manifest's `portable.artifact`
// field points at the .wasm; the loader surfaces it as
// `component.wasmArtifact` so downstream deployment tooling locates
// it without re-parsing the manifest.
//
// This consumer picks up whichever variant of the manifest is
// present:
//   - the built manifest (`wasmos-extension.portable.built.json`)
//     when `pnpm pack:portable` has been run — `wasmArtifact` will
//     be populated
//   - the source manifest (`wasmos-extension.portable.json`)
//     otherwise — `wasmArtifact` will be undefined, and the consumer
//     still round-trips through the browser fallback
//
// Node + file:// URLs are enough; the same code path runs in the
// browser when the manifest + entrypoint are served over http(s)://.

import { existsSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
    loadHostComponent,
    HostComponentRegistry,
} from "@wasmos/host-component";

const here = dirname(fileURLToPath(import.meta.url));

function selectManifestPath() {
    const built = resolve(here, "wasmos-extension.portable.built.json");
    if (existsSync(built)) return built;
    return resolve(here, "wasmos-extension.portable.json");
}

async function main() {
    const manifestUrl = pathToFileURL(selectManifestPath()).href;
    const entrypointBase = pathToFileURL(`${here}/`).href;

    const component = await loadHostComponent(manifestUrl, entrypointBase);

    const registry = new HostComponentRegistry();
    registry.register(component.implementation, component.adapter.interfaceId);

    for (const level of ["debug", "info", "warning", "error"]) {
        component.adapter.invoke("write", [level, `hello at ${level} (portable)`]);
    }

    // The implementation looked up through the registry is the
    // `host` variant with `execution: "trusted-realm"` — the JS
    // ran directly in this realm. That is the intended browser-side
    // fallback for portable-wasm (see D-019 §Decision property 3
    // "portable-wasm" — the embedded engine is for non-browser
    // hosts, not for the browser).
    const impl = registry.lookup(component.adapter.interfaceId);
    if (impl?.kind !== "host") {
        throw new Error(
            `expected host implementation, got ${impl?.kind ?? "undefined"}`,
        );
    }

    return {
        manifest: component.manifest.name,
        isolation: component.manifest.isolation,
        execution: impl.execution,
        // The URL of the .wasm sidecar `pack:portable` produces. A
        // non-browser host loader would fetch this URL and pass the
        // bytes into `WebAssembly.instantiate` / the wasm
        // component-model runtime. In the browser realm this
        // consumer only records that the sidecar exists.
        wasmArtifactHref: component.wasmArtifact?.href,
    };
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
    main()
        .then((result) => {
            // eslint-disable-next-line no-console
            console.log(JSON.stringify(result));
        })
        .catch((err) => {
            // eslint-disable-next-line no-console
            console.error(err);
            process.exit(1);
        });
}

export { main };
