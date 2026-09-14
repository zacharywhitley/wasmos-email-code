// D-019 Phase-1 worked-example consumer.
//
// 1. Load the sibling `wasmos-extension.json` manifest through
//    `@wasmos/host-component`'s loader. `loadHostComponent`
//    fetches the manifest, dynamic-imports the entrypoint,
//    validates the module against `wasmos:log/log-implementer@0.1.0`,
//    and returns a `HostComponent` wrapping the JS `write` function
//    in a WIT-shape-validated adapter.
// 2. Register the resulting implementation against a
//    `HostComponentRegistry` keyed on the fully-qualified WIT
//    interface identifier (`wasmos:log/log@0.1.0`). A downstream
//    caller that requires that interface looks it up here — the
//    caller does not know or care whether a Wasm binary, a JS host
//    component, or a remote transport answered.
// 3. Invoke the registered `write` at each severity through the
//    registry-mediated handle. Read back the extension's ring
//    buffer and print it.
//
// Node + `file://` URLs are enough — no browser, no bundler. The
// same code path runs in the browser when `manifestUrl` +
// `entrypointBase` are `http(s)://` URLs.

import { pathToFileURL } from "node:url";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
    loadHostComponent,
    HostComponentRegistry,
} from "@wasmos/host-component";

async function main() {
    const here = dirname(fileURLToPath(import.meta.url));
    const manifestUrl = pathToFileURL(
        resolve(here, "wasmos-extension.json"),
    ).href;
    const entrypointBase = pathToFileURL(`${here}/`).href;

    const component = await loadHostComponent(manifestUrl, entrypointBase);

    const registry = new HostComponentRegistry();
    registry.register(component.implementation, component.adapter.interfaceId);

    // Walk every severity level so the fixture round-trips the
    // adapter's enum validator + the extension's ring buffer at
    // each of the four tags the WIT declares.
    for (const level of ["debug", "info", "warning", "error"]) {
        component.adapter.invoke("write", [level, `hello at ${level}`]);
    }

    // Reach into the extension module through the registered
    // implementation — `impl.module` is the same object the loader
    // dynamic-imported. A production consumer would go through the
    // WIT-declared surface only; the example reads the buffer so
    // the reader can see the effect of the four dispatch calls.
    const impl = registry.lookup(component.adapter.interfaceId);
    if (impl?.kind !== "host") {
        throw new Error(
            `expected host implementation, got ${impl?.kind ?? "undefined"}`,
        );
    }
    if (impl.execution !== "trusted-realm") {
        throw new Error(
            `expected trusted-realm execution, got ${impl.execution}`,
        );
    }
    const buffer = impl.module.ringBuffer;

    // eslint-disable-next-line no-console
    console.log("---- ring buffer ----");
    for (const entry of buffer) {
        // eslint-disable-next-line no-console
        console.log(JSON.stringify({ level: entry.level, message: entry.message }));
    }

    return buffer;
}

// If invoked as a script (`node consumer.mjs`), run the demo. When
// imported by the sibling vitest suite, `main` is imported and
// awaited from there so the test can assert on the ring buffer.
if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
    main().catch((err) => {
        // eslint-disable-next-line no-console
        console.error(err);
        process.exit(1);
    });
}

export { main };
