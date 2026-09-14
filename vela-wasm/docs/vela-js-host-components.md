# Vela JavaScript Host Components — Architectural Companion

**Status:** companion spec, 2026-08-07
**Frames:** [decisions.md#d-019](./decisions.md#d-019)
**Companion to:** [vela-framework.md](./vela-framework.md), [vela-strategy.md](./vela-strategy.md), [vela-progressive-reactivity.md](./vela-progressive-reactivity.md), [vela-styling-ir.md](./vela-styling-ir.md), [vela-d3-integration.md](./vela-d3-integration.md), [vela-auth.md](./vela-auth.md), [vela-fortunecookie-integration.md](./vela-fortunecookie-integration.md)
**Depends on:** [D-001](./decisions.md#d-001), [D-002](./decisions.md#d-002), [D-013](./decisions.md#d-013), [D-014](./decisions.md#d-014), [D-015](./decisions.md#d-015), [D-016](./decisions.md#d-016), [D-017](./decisions.md#d-017), [D-018](./decisions.md#d-018)

## Preamble

**WIT is the contract; WebAssembly is one implementation strategy among several.** A JavaScript developer targeting the browser can implement a Vela extension that satisfies a WIT world and register it against WasmOS's component registry without compiling their JavaScript through `componentize-js` into a `.wasm` component that ships an embedded JavaScript runtime. The extension runs directly in the browser's ambient JavaScript engine — no nested VM, no canonical-ABI transit for values that never leave the realm, no download cost for a JavaScript interpreter that duplicates the one V8 / SpiderMonkey / JavaScriptCore already provides.

This document is the deep-dive companion to [D-019](./decisions.md#d-019). D-019 states the decision, the five binding properties, the sandbox framing, the closed alternatives, and the consequences; it does not prescribe the manifest schema, the runtime library's exported API, or the worker dispatcher's wire shape. This spec does. Read the two together: D-019 is what was decided; this document is what was built and what remains to build.

All three phases have landed as of 2026-08-07. `wit/deps/wasmos-log/log.wit` declares the world; `packages/host-component/` (published as `@wasmos/host-component`) ships the runtime library with 105 vitest tests covering Phase-1 (49) + Phase-2 (46 new / -1 obsolete) + Phase-3 (11 new); `examples/js-host-log/` runs the whole pipeline end-to-end under Node across all three modes (trusted-realm + worker + portable-wasm) without a browser. Phase-3 additionally ships `scripts/pack-portable.mjs` for building the `.wasm` sidecar via `@bytecodealliance/componentize-js` — an optional peer dependency the runtime library does not require. The design intent extends past what shipped; this document is authoritative for the design.

Cross-references are pervasive. When the discussion reaches a topic another decision or companion spec already covers, this document defers rather than restates. [D-001](./decisions.md#d-001) is the browser/capsule boundary; [D-013](./decisions.md#d-013) is mount-time capability enforcement; [D-015](./decisions.md#d-015) is the authorization model; [D-016](./decisions.md#d-016) is the provider-neutral authorization interface; [D-017](./decisions.md#d-017) is the policy DSL that compiles to authority records; [D-018](./decisions.md#d-018) is D3-as-visual-encoding-layer. Each shows up where it matters.

## The three-mode deployment model

D-019 §Decision property 3 declares three deployment modes. All three satisfy the same WIT world; the mode is a deployment-time choice, not a source-language change. The extension author picks one; the loader picks the adapter. A downstream consumer that requires `wasmos:log/log@0.1.0` does not know or care which mode answered — the [D-019 §Decision property 1](./decisions.md#d-019) polymorphism holds across all three.

### trusted-realm

`isolation: "trusted-realm"` runs the extension in the same JavaScript realm as the host application. The loader dynamic-imports the extension module and invokes its exports directly. There is no serialization boundary; a call to `adapter.invoke("write", ["info", "hello"])` reduces to a direct function call on the loaded module. Values do not cross a wire.

The security model is exactly "any ordinary imported JS module." A trusted-realm extension can reach `window`, `document`, `fetch`, `localStorage`, and every other ambient browser API — because it is executing in the page's realm. The WIT capability model gives the extension author a programming-model discipline (the extension only sees imports the WIT world declares) but does not enforce runtime isolation. That is what the mode name says: the realm is trusted, and the extension participates in that trust.

Appropriate for **first-party extensions** — extensions the application author wrote, code-reviewed, and deployed alongside the rest of the application. Same trust boundary as any imported npm module or `<script>` tag. Not appropriate for third-party or marketplace-sourced extensions.

Performance characteristics: fastest available path. No `postMessage` cost, no structured-clone serialization, no async boundary imposed by the transport. Synchronous WIT surfaces stay synchronous end-to-end.

Phase-1 supports only this mode. `packages/host-component/src/loader.ts` throws `UnsupportedIsolationError` for the other two.

### worker-isolated

`isolation: "worker"` spawns a `Worker` (a browser Web Worker; on Node, a `worker_threads` `Worker` — the runtime library is careful to keep the split behind a small platform shim). The extension module dynamic-imports inside the worker. Every call to `adapter.invoke(...)` from the parent realm serializes through `postMessage`, executes in the worker, and returns via `postMessage` again. Every call is inherently asynchronous.

The security model is what the worker gives the parent, minus what the parent hands the worker:

- No DOM access — a Web Worker has no `window` or `document`. `fetch` is available but observable through the parent's CSP.
- No direct application-object access — the extension cannot reach into the parent's realm; it sees only messages the parent posts.
- No ambient capability — every capability the worker uses must be injected as an import object at construction; the WIT world's `capabilities.required` declares the grant set.
- Terminable — `worker.terminate()` stops the extension immediately; the parent's `adapter.invoke(...)` promises settle to a `WorkerTerminatedError`.
- CPU-observable — the parent can measure how long an invocation took and reject an extension that violates a budget.

This is the **default for marketplace / third-party extensions**. A malicious or buggy extension loaded into worker-isolation cannot monkey-patch the parent realm's globals, cannot inspect the application's objects, cannot modify prototypes, and cannot reach ambient browser APIs the parent did not proxy through the injected capability surface. The [D-019 §"The sandbox framing" second paragraph](./decisions.md#d-019) is the exact motivation: a first-party extension is as safe as ordinary browser JS; a third-party extension needs a real boundary, and worker-isolation is that boundary in the browser-native case.

Performance characteristics: `postMessage` cost per call, structured-clone serialization for arguments and return values (which means WIT surfaces that carry `resource` handles need a proxy protocol — the worker holds the resource, the parent holds a numeric handle), async-by-construction. Not appropriate for synchronous fast paths; appropriate when the isolation is worth the round trip.

Phase-2 landing. Wire shape is normative and documented in [§The worker dispatcher wire shape](#the-worker-dispatcher-wire-shape).

### portable-wasm

`isolation: "portable-wasm"` triggers a two-target build: the JavaScript source flows through `componentize-js` (Mohabi) into a `.wasm` component that bundles a JavaScript engine (SpiderMonkey today, others later), AND the same source runs directly in the browser realm via the trusted-realm or worker fallback the manifest declares. The manifest keeps `target: "browser-js"` — the JS source is what runs on the browser side; the `.wasm` sidecar is what non-browser hosts (Wasmtime, WAMR, Nanos, a native WasmOS instance) consume.

The tradeoff is honest: a `componentize-js`-produced component bundles a JavaScript engine, which adds several megabytes of download in the browser case (where the browser already ships an engine) and startup cost every host pays. Portable-wasm exists because SOME extensions must run under BOTH a browser and a non-browser host — a `wasmos:log` implementer that emits to a browser `console` in the browser but to a systemd journal on Nanos, for example, cannot pick "trusted-realm only" and still be portable. The extension author who does not need cross-host portability should pick `trusted-realm` or `worker` instead.

The semantics are identical to the other two modes: same WIT world, same `capabilities.required`, same `HostComponentRegistry` lookup. What differs is that portable-wasm carries a `portable` block in its manifest naming the WIT source, the desired output path, an optional browser-realm fallback, and — once the pack step has run — the URL of the produced `.wasm` artefact. The loader in the browser realm follows the fallback and populates `HostComponent.wasmArtifact` with the artefact URL; a non-browser host loader (out of this document's scope) fetches the URL and drives WIT-component instantiation directly.

**Phase-3 shipped 2026-08-07.** The loader recognises `isolation: "portable-wasm"` (Phase-1 + Phase-2 threw `UnsupportedIsolationError` here). The Bytecode-Alliance-side `@bytecodealliance/componentize-js` is an OPTIONAL peer dependency the runtime library does not require — a portable-wasm manifest loads in a browser realm without it. The pack script (`packages/host-component/scripts/pack-portable.mjs`) invokes componentize-js when the extension author has installed it; see [§The pack script](#the-pack-script) below.

### Decision matrix

| Concern | trusted-realm | worker | portable-wasm |
|---|---|---|---|
| Extension author trust | first-party only | third-party ok | third-party ok |
| DOM access | yes (ambient) | no | no |
| Ambient browser API access | yes | no | no |
| Capability injection required | no | yes | yes |
| Sync WIT surface stays sync | yes | no (postMessage) | yes (in-Wasm call) |
| Terminable mid-invocation | no | yes (`worker.terminate()`) | host-dependent |
| Structured-clone serialization | no | yes | no (canonical ABI) |
| Runs under non-browser host | no | no | yes |
| Download cost | JS module only | JS module only | JS module + JS engine |
| Startup cost | dynamic-import | worker + import | Wasm instantiate + engine boot |
| Phase | Phase-1 (shipped) | Phase-2 (shipped) | Phase-3 (shipped) |
| Loader status | supported | supported | supported (browser: falls back to trusted-realm or worker; non-browser hosts consume the .wasm sidecar) |

Isolation is deployment policy, not a source-language change. The same `extension.mjs` can ship under any of the three modes; the manifest picks the mode; the loader picks the adapter.

## The manifest

`wasmos-extension.json` is the deployment descriptor. It sits next to the extension's entrypoint (relative paths in the manifest resolve against the manifest's own location) and carries every field the loader needs to decide which adapter to construct.

The full schema is exported from `@wasmos/host-component/manifest` as `WASMOS_EXTENSION_MANIFEST_SCHEMA` — a JSON Schema draft 2020-12 constant that downstream tooling (a VSCode extension that lints manifests, a `vela pack --lint` step, a marketplace validator) can consume without redeclaring the field names.

### Fields

- **`name`** — human-readable extension name. Used by log messages, error surfaces, and marketplace tooling. Not required to be globally unique — the registry keys on the WIT interface identifier, not the manifest name.
- **`world`** — fully-qualified WIT world the extension implements. Includes the interface path AND the version tag, e.g. `wasmos:log/log-implementer@0.1.0`. The loader passes this to `createHostAdapter` so the adapter can look the world's shape up in its descriptor table.
- **`entrypoint`** — path (relative to the manifest's location) to the ES module the loader dynamic-imports. Resolved against the `entrypointBase` argument passed to `loadHostComponent` at call time.
- **`target`** — deployment target. `browser-js` for a JS module the browser's ambient engine runs; `wasm` for a `.wasm` component compiled ahead-of-time. `browser-js` is the only value the browser-side loader accepts (portable-wasm manifests still carry `target: "browser-js"` because the JS is what runs on the browser side; the `.wasm` sidecar is what non-browser hosts consume).
- **`isolation`** — isolation policy per D-019 §Decision property 3. `trusted-realm` (Phase-1), `worker` (Phase-2), `portable-wasm` (Phase-3). All three shipped.
- **`capabilities.required`** — list of fully-qualified WIT interface identifiers the extension will import. Phase-1 does not enforce the list at load time (the trusted-realm mode does not mediate imports); Phase-2+ uses it to decide which import objects to inject through the worker boundary, and a marketplace loader uses it to build the audit record for the [D-013](./decisions.md#d-013) mount-time capability check.
- **`portable`** — optional Phase-3 block declaring how the pack step produces the `.wasm` sidecar and how the browser-realm loader falls back. Fields: `wit` (path to the WIT source `componentize-js` binds against), `output` (where the pack step writes the produced `.wasm`; defaults to `dist/extension.component.wasm`), `artifact` (URL of the produced `.wasm` — the pack step populates this in the emitted companion manifest), `browserFallback` (`"trusted-realm"` or `"worker"` — how the browser-realm loader executes the JS; defaults to `"trusted-realm"`).

`additionalProperties: false` is intentional at both the top level and inside `capabilities`. A typo in the manifest (`entrypont` instead of `entrypoint`) surfaces at load time as a `ManifestError` with `.field === "entrypont"`, not as a mysterious "entrypoint missing" downstream.

### Example: trusted-realm

The Phase-1 worked example's manifest (`examples/js-host-log/wasmos-extension.json`) is exactly this shape:

```json
{
  "name": "js-host-log",
  "world": "wasmos:log/log-implementer@0.1.0",
  "entrypoint": "./extension.mjs",
  "target": "browser-js",
  "isolation": "trusted-realm",
  "capabilities": {
    "required": ["wasmos:log/log@0.1.0"]
  }
}
```

The extension implements the log ABI as a plain 30-line ES module. The consumer loads the manifest through `loadHostComponent`, registers the resulting `ComponentImplementation.host` variant against a `HostComponentRegistry`, and invokes `write` through the returned adapter. No Wasm binary, no `componentize-js`, no bundler, no browser.

### Example: worker (Phase-2)

Same extension source, deployed for third-party trust:

```json
{
  "name": "marketplace-log-sink",
  "world": "wasmos:log/log-implementer@0.1.0",
  "entrypoint": "./extension.mjs",
  "target": "browser-js",
  "isolation": "worker",
  "capabilities": {
    "required": ["wasmos:log/log@0.1.0"]
  }
}
```

The only field difference is `isolation`. The loader spawns a `Worker`, dynamic-imports the module inside it, mounts the dispatcher on both sides, and returns a `HostComponent` whose `adapter.invoke(...)` proxies through `postMessage`. The extension author writes the same code either way; the deployment picks the boundary.

### Example: portable-wasm (Phase-3)

Same extension source, targeting cross-host portability:

```json
{
  "name": "portable-log-sink",
  "world": "wasmos:log/log-implementer@0.1.0",
  "entrypoint": "./extension.mjs",
  "target": "browser-js",
  "isolation": "portable-wasm",
  "capabilities": {
    "required": ["wasmos:log/log@0.1.0"]
  },
  "portable": {
    "wit": "../../wit/deps/wasmos-log",
    "output": "./dist/extension.component.wasm",
    "browserFallback": "trusted-realm"
  }
}
```

`target: "browser-js"` still applies: the JS is what runs on the browser side, via `portable.browserFallback` (defaults to `trusted-realm`). The `.wasm` sidecar that `pack:portable` writes to `portable.output` is what non-browser hosts (Wasmtime / WAMR / Nanos / a native WasmOS instance) load — portable-wasm is a "worst-case portable" declaration, not a mandate to pay the embedded-engine cost when a native path is available.

Once the pack step has run, it emits a companion manifest (`<basename>.built.json`) with `portable.artifact` populated. A browser-realm loader that consumes the built manifest surfaces the artefact URL on `HostComponent.wasmArtifact`; downstream deployment tooling reads that URL to ship the sidecar without re-parsing the manifest.

### The pack script

The pack step lives at `packages/host-component/scripts/pack-portable.mjs` and is wired into the worked example as `pnpm --filter @wasmos/example-js-host-log pack:portable`. It reads a portable manifest, invokes `@bytecodealliance/componentize-js` against the manifest's WIT + world, writes the `.wasm` to `portable.output`, and emits a companion `<basename>.built.json` with `portable.artifact` populated.

componentize-js is an **optional peer dependency** the runtime library does not require. Extension authors install it locally when they want to produce the sidecar:

```sh
pnpm add -D @bytecodealliance/componentize-js
pnpm pack:portable
```

If componentize-js is not installed, the pack step exits 1 with the exact remediation message rather than silently skipping — the browser-fallback path of the loader continues to work either way.

Node compatibility: componentize-js is ESM-only. Node 26's `import.meta.resolve` ignores its `parent` argument for cross-directory lookups, and `createRequire().resolve` cannot handle componentize-js's `"exports"`-only `package.json`; the pack script therefore spawns a short-lived `node --input-type=module` subprocess with cwd set to the manifest's directory so `import.meta.resolve` walks the correct `node_modules` tree, then dynamic-imports the resulting URL.

Verified on `@bytecodealliance/componentize-js@0.22.0` (Node 26.5.0): the worked example's 30-line extension produces a ~12 MB `.wasm` component including the bundled SpiderMonkey engine.

## The runtime library

`@wasmos/host-component` is the Phase-1 runtime. Every export is documented below with the source of truth cross-referenced.

### `parseManifest` + `ManifestError`

```ts
import { parseManifest, ManifestError } from "@wasmos/host-component";

try {
  const manifest = parseManifest(json);
  // manifest is fully typed as WasmosExtensionManifest
} catch (err) {
  if (err instanceof ManifestError) {
    console.error(`bad manifest at ${err.field}: ${err.message}`);
  }
  throw err;
}
```

`parseManifest` is total — either it returns a fully-typed `WasmosExtensionManifest`, or it throws a `ManifestError`. There is no "best-effort" partial output, no `undefined` normalization for missing fields, no default fallback for a bad enum value. `ManifestError.field` is a JSON-pointer-ish dotted path (`capabilities.required[3]`) so a downstream tool can point at the exact byte range that broke.

Exposed as a discrete helper (not just an internal step of `loadHostComponent`) so a marketplace validator or a `vela pack` lint step can reuse the validator without pulling in the loader's `fetch` / `import` plumbing.

### `createHostAdapter` + `HostAdapter` + `AdapterError`

```ts
import { createHostAdapter, AdapterError } from "@wasmos/host-component";

const module = await import("./extension.mjs");
const adapter = createHostAdapter(module, "wasmos:log/log-implementer@0.1.0");

adapter.world;         // "wasmos:log/log-implementer@0.1.0"
adapter.interfaceId;   // "wasmos:log/log@0.1.0"
adapter.methods.write; // wrapped callable — validates + dispatches
adapter.invoke("write", ["info", "hello"]);
```

`createHostAdapter` does three checks in order:

1. **Find the method.** For each function the world's descriptor declares, walk three locations on the module in order: a top-level export (`export function write(...)`), a property on a `default` export (`export default { write() {...} }`), a property on an `implementer` export (`export const implementer = { write() {...} }`). The first hit wins. The extension author picks whichever style suits their module; the adapter does not care.
2. **Check arity.** The callable's `.length` must equal the descriptor's arity, OR be zero (a spread-signature `function (...args) {}` is a legitimate way to write a delegator and reports `length === 0`). A fixed signature of the WRONG size throws `AdapterError` at load time — a missing parameter surfaces here, not as a runtime `undefined`.
3. **Wrap with validators.** Each callable is bound to the module and wrapped so every invocation runs the descriptor's per-argument validators before dispatch. For the log world's `write(level, message)`, that means the `level` enum validator (rejects anything outside `"debug" | "info" | "warning" | "error"`) and the `string` message validator (rejects non-strings). The wrap mirrors the canonical-ABI trap shape — a Wasm implementation would trap on an out-of-range enum tag; the JS adapter throws `AdapterError` at the same point with the same failure mode.

An unregistered world (one for which no `WorldDescriptor` has been registered via `registerWorldDescriptor`) throws `AdapterError` at `createHostAdapter` time. The extension mechanism `registerWorldDescriptor` lets a downstream package teach the adapter about additional worlds without editing `adapter.ts`; a Phase-2+ landing that generates descriptors from WIT metadata replaces the hand-rolled Phase-1 `LOG_IMPLEMENTER_DESCRIPTOR` with generator output without changing this API.

### `loadHostComponent` + `HostComponent` + `UnsupportedIsolationError`

```ts
import { loadHostComponent, UnsupportedIsolationError } from "@wasmos/host-component";

const component = await loadHostComponent(manifestUrl, entrypointBase);
component.manifest;       // WasmosExtensionManifest
component.adapter;        // HostAdapter
component.implementation; // { kind: "host", module, world }
```

`loadHostComponent` fetches the manifest, parses + validates it, dynamic-imports the entrypoint, adapts the module against the manifest's declared world, and returns a `HostComponent` with the three fields above. The `manifestUrl` may be `http://`, `https://`, or `file://` — Node tests and browser deployments share one entry point. `entrypointBase` is the URL / filesystem prefix relative paths in the manifest resolve against; the common case is the directory the manifest lives in.

The isolation dispatch is now complete across all three modes. `trusted-realm` (Phase-1) dynamic-imports the entrypoint in the parent realm; `worker` (Phase-2) spawns the extension inside a `Worker` and returns a proxy-backed adapter; `portable-wasm` (Phase-3) falls back to trusted-realm (or worker, per `portable.browserFallback`) for the actual in-realm execution while populating `HostComponent.wasmArtifact` with the URL of the `.wasm` sidecar for downstream deployment. `UnsupportedIsolationError` is retained as an exported class so legacy callers pattern-matching on it continue to compile, but no loader path constructs it in the Phase-3 build.

`fetchManifest` is exported separately for callers that want just the parse-and-validate step without the dynamic-import (a marketplace loader that fetched a bundle envelope, an IDE that lints on save).

### `HostComponentRegistry` + `DuplicateRegistrationError` + `RegistryHandle`

```ts
import { HostComponentRegistry, DuplicateRegistrationError } from "@wasmos/host-component";

const registry = new HostComponentRegistry();
const handle = registry.register(component.implementation, "wasmos:log/log@0.1.0");

const impl = registry.lookup("wasmos:log/log@0.1.0");
// impl is a ComponentImplementation — kind "wasm", "host", or "remote"

handle.unregister();
```

Resolution keys on the fully-qualified WIT interface identifier (`wasmos:log/log@0.1.0`), NOT the world (`wasmos:log/log-implementer@0.1.0`) or the extension name. A world may declare multiple interfaces; the caller registers each interface separately, or in one call by passing an array of identifiers, with the same implementation object.

Duplicate registration throws `DuplicateRegistrationError` eagerly rather than falling back to last-write-wins semantics — a collision is almost always a bug (two extensions racing for the same capability), and the registry surfaces it at registration time rather than as a mysterious "wrong provider" downstream. A hot-reload dev flow that legitimately wants to replace an implementation calls `unregister(interfaceId)` first (or holds a `RegistryHandle` and calls `.unregister()`).

Multi-interface registration is transactional: if any identifier in a passed array already has an implementation, the whole call rolls back. A collision on the second identifier leaves the registry exactly as it was.

### `ComponentImplementation` — the polymorphism seam

```ts
type ComponentImplementation =
  | { readonly kind: "wasm"; readonly artifact: Uint8Array | URL; readonly world: string }
  | { readonly kind: "host"; readonly execution: "trusted-realm"; readonly module: object; readonly world: string }
  | { readonly kind: "host"; readonly execution: "worker"; readonly world: string }
  | { readonly kind: "remote"; readonly transport: RemoteTransport };
```

This is D-019 §Decision property 1 in code. A consumer that resolves `wasmos:log/log@0.1.0` from the registry gets back a `ComponentImplementation` and pattern-matches on `.kind` — a Wasm binary, a JS host component (further discriminated by `execution`), or a remote transport all satisfy the same WIT world; the caller decides how to invoke based on the variant.

Phase-1 + Phase-2 wire the `host` variant end-to-end across both execution modes. Phase-3 does NOT construct the `wasm` variant in the browser realm — portable-wasm's browser fallback still returns a `host` variant (the JS runs directly). Non-browser host loaders construct the `wasm` variant by fetching the URL surfaced on `HostComponent.wasmArtifact`; that construction sits outside `@wasmos/host-component`. The `remote` variant is a placeholder — the `RemoteTransport` interface is deliberately empty because freezing a wire shape now would foreclose design choices (WebSocket vs postMessage vs WebTransport vs raw HTTP) the remote-transport landing needs to make against a concrete use case.

The `wasm` variant's `binary` field is retained as a deprecated alias for `artifact` so pre-Phase-3 callers pattern-matching on the old shape continue to compile — new code should read `artifact`.

**Rust side (2026-08-08).** The polymorphism now exists on the Rust side too. `crates/wasmos-ui-runtime-core/src/component_impl.rs` ships `ComponentImplementation::{Wasm(Arc<Component>), Host(Arc<dyn HostComponent>), Remote(Arc<dyn RemoteComponent>)}` — the enum + traits mirror the shape above, `Send + Sync`, no new dependencies. `ComponentCache` (the shared registry consumed by both `wasmos-ui-runtime` and `wasmos-ui-ssr`) now stores `Arc<ComponentImplementation>` values and exposes `register_host` / `register_remote` for pre-registering non-Wasm variants alongside the compile-on-miss Wasm path. `UiRuntime::mount` and `SsrRuntime::render` dispatch on the variant; the Wasm arm is byte-identical to the pre-D-019 path, the `Host` and `Remote` arms return a legible `RuntimeError::internal` naming the trait's identifier until a Phase-4+ dispatcher wires the trait invocations through. See `crates/wasmos-ui-runtime-core/README.md` for the full public surface. The Rust `HostComponent` trait does **not** run JavaScript — a Rust-hosted JS extension would go through componentize-js as a wasm sidecar and surface as another `Wasm` variant, not `Host`. The `RemoteComponent` trait is a placeholder (declaration + no-op test-only impl) so the enum stays exhaustive from day one; the transport landing owns the wire.

### Worked example, unpacked

The `examples/js-host-log/consumer.mjs` file runs the full pipeline. Reproduced with commentary:

```js
import { pathToFileURL } from "node:url";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
    loadHostComponent,
    HostComponentRegistry,
} from "@wasmos/host-component";

async function main() {
    // Build file:// URLs for the sibling manifest + its directory.
    // In the browser, these would be http(s):// URLs; the loader
    // handles both.
    const here = dirname(fileURLToPath(import.meta.url));
    const manifestUrl = pathToFileURL(
        resolve(here, "wasmos-extension.json"),
    ).href;
    const entrypointBase = pathToFileURL(`${here}/`).href;

    // Fetch + validate the manifest, dynamic-import the entrypoint,
    // adapt against wasmos:log/log-implementer@0.1.0.
    const component = await loadHostComponent(manifestUrl, entrypointBase);

    // Register the polymorphic implementation against the interface
    // identifier — NOT the world — so a downstream consumer that
    // requires the log interface finds it here.
    const registry = new HostComponentRegistry();
    registry.register(component.implementation, component.adapter.interfaceId);

    // Invoke through the adapter. Each call runs the level enum +
    // string validators before dispatching to the underlying
    // extension.mjs `write` export.
    for (const level of ["debug", "info", "warning", "error"]) {
        component.adapter.invoke("write", [level, `hello at ${level}`]);
    }

    // Reach into the implementation to read back the extension's
    // ring buffer. A production consumer would only touch the
    // WIT-declared surface; the example reads the buffer so the
    // reader can see the effect of the four dispatch calls.
    const impl = registry.lookup(component.adapter.interfaceId);
    if (impl?.kind !== "host") {
        throw new Error(`expected host implementation, got ${impl?.kind ?? "undefined"}`);
    }
    return impl.module.ringBuffer;
}
```

Every call in that file resolves to an export of `@wasmos/host-component/src/index.ts`. There is no invented API. The 105 vitest tests under `packages/host-component/src/*.test.ts` + `scripts/*.test.mjs` exercise every code path this snippet touches; the sibling `examples/js-host-log/test/consumer.test.mjs` runs the whole `main` function and asserts on the returned ring buffer.

## The worker dispatcher wire shape

Phase-2 wires the `isolation: "worker"` path. The concrete `packages/host-component/src/worker/` implementation may differ slightly at landing time — the wire shape below is normative; the internal module layout is not. A Phase-2 landing that deviates from this wire shape must amend this section first.

### Message envelope

Every message crossing the worker boundary is one of three envelope shapes:

```ts
type WorkerBootstrap = {
    readonly type: "bootstrap";
    readonly manifest: WasmosExtensionManifest;
    readonly entrypointBase: string;
    readonly capabilities: Readonly<Record<string, unknown>>;
};

type WorkerRequest = {
    readonly type: "invoke";
    readonly id: number;             // correlation id, monotonic per parent
    readonly method: string;         // WIT method name, e.g. "write"
    readonly args: readonly unknown[]; // structured-cloneable positional args
};

type WorkerResponse =
    | { readonly type: "ready" }
    | { readonly type: "result"; readonly id: number; readonly value: unknown }
    | { readonly type: "error"; readonly id: number; readonly error: SerializedError };
```

The `id` field correlates a `WorkerRequest` with the `WorkerResponse` that satisfies it. The parent keeps a `Map<number, { resolve, reject }>` and dispatches in the `postMessage` handler; a settled `id` clears the entry.

### Lifecycle

The handshake is strictly ordered:

1. **Parent constructs the worker.** `new Worker(runtimeUrl, { type: "module" })` — where `runtimeUrl` is the worker-side dispatcher entrypoint `@wasmos/host-component` ships alongside the main runtime. No user code runs yet; the dispatcher is a fixed script.
2. **Parent posts bootstrap.** `worker.postMessage({ type: "bootstrap", manifest, entrypointBase, capabilities })`. The dispatcher dynamic-imports the manifest's `entrypoint`, adapts it against the manifest's world, and stores the resulting `HostAdapter` in its module scope.
3. **Worker posts `{ type: "ready" }`.** Signals the dispatcher is prepared to serve invocations. The parent's `loadHostComponent` returns to its caller only after this message arrives.
4. **Parent begins dispatch.** Every `adapter.invoke(name, args)` call sends a `WorkerRequest`; the parent's promise resolves or rejects on the matching `WorkerResponse`.
5. **Round-trip continues until termination.**

Bootstrap is a single point of failure by design. Any error before `ready` — a bad manifest, a dynamic-import failure, an adapter-shape mismatch — surfaces to the parent as a `WorkerResponse` with `type: "error"` and `id: 0` (a reserved sentinel for pre-ready errors), OR as a worker `error` event the parent's `Worker.onerror` handler converts to a `HostComponentLoadError`. The parent's `loadHostComponent` promise rejects; the worker is terminated; no partially-loaded state survives.

### Error propagation

A throw inside the worker's module surface — including `AdapterError` from a validator, a runtime exception from the extension's own code, or a `TypeError` from a bad structured-clone target — is caught at the dispatcher boundary and serialized into a `WorkerResponse.error` shape:

```ts
type SerializedError = {
    readonly name: string;         // Error subclass name, e.g. "AdapterError"
    readonly message: string;
    readonly stack?: string;
    readonly detail?: Readonly<Record<string, unknown>>; // AdapterError.detail etc.
};
```

The parent's dispatcher reconstructs an `Error` (or a matching `AdapterError` / `RemoteInvocationError` subclass) and rejects the promise. The reconstructed error's `.name` and `.stack` preserve the origin so a caller's `catch` block can match on `err instanceof AdapterError` for validator failures the same way it does in trusted-realm mode.

Non-serializable throws (an exception carrying a `Symbol` or a circular object graph) degrade to a `RemoteInvocationError` with `.cause` populated from the string form. The parent never sees the raw worker exception object — structured clone forbids it — but never sees `undefined` either.

### Termination

`worker.terminate()` from the parent:

- Stops the worker immediately. No `finally` blocks run, no pending microtasks flush.
- Every outstanding `WorkerRequest` in the parent's correlation map rejects with `WorkerTerminatedError`.
- The parent's `HostComponent` handle transitions to a terminated state; subsequent `adapter.invoke(...)` calls reject synchronously with the same error class.
- The `HostComponentRegistry` entry is NOT auto-unregistered — an out-of-band `unregister` from the caller drops it. The registry deliberately does not track worker lifetime; a caller that wants that coupling holds a `RegistryHandle` and calls `.unregister()` in the same code path that calls `.terminate()`.

Termination is the marketplace-critical operation. A misbehaving third-party extension that pegs CPU, allocates unboundedly, or refuses to respond to invocations is stopped by a single parent-side call. The parent can measure invocation latency (the correlation-id round trip gives a natural instrument), decide the extension has exceeded budget, and terminate — no cooperation from the extension required.

### Capability injection

**Shipped 2026-08-07** as the D-019 cross-worker capability-granting follow-up (the wave that landed after the Phase-2 harness itself). The wire shape is documented here as concrete reality; the sections above cover the parent-invokes-worker direction, and this one covers the worker-invokes-parent direction.

**Loader surface.** `loadHostComponent` accepts an optional `grants: ReadonlyMap<string, HostAdapter>` — an interface-id → parent-side adapter map. Each entry names a WIT interface the parent is granting to the worker, plus the adapter that will service reverse-invokes on that interface. A typical shape:

```ts
const auditAdapter = createHostAdapter(sinkModule, "wasmos:log/audit-sink@0.1.0");
const component = await loadHostComponent(manifestUrl, entrypointBase, {
    workerFactory: makeWorkerFactory(),
    grants: new Map([
        ["wasmos:log/audit-sink@0.1.0", auditAdapter],
    ]),
});
```

The loader translates each grant entry into a `WorkerCapabilityDescriptor` — the interface id plus the method-name list from the adapter's `methods` map — and includes the descriptor array in the `WorkerBootstrap` frame's `capabilities` field. The actual adapter implementations stay on the parent; only the method-name metadata crosses the wire.

**Worker surface.** Inside the worker, the dispatcher builds a `WorkerCapabilityContext` from the descriptor list — a per-interface object whose leaves are proxy functions the extension invokes to call back into the parent-side capability. Two access styles are supported:

- **Factory style.** If the extension module exports `createExtension(context)`, the dispatcher calls it at bootstrap and passes the context. The factory's return value replaces the module for adapter-shape validation, so the factory can compose its own methods around the granted capabilities and expose exactly the WIT surface the world requires.
- **Global-lookup style.** For extensions authored as bare top-level exports, the dispatcher stamps the context onto `self.__wasmos_capabilities`. The extension imports `getWorkerCapabilities` from `@wasmos/host-component/worker/context` to read it. Both styles reach the SAME context object; the accessor is the fallback when the factory shape is inconvenient.

**Reverse-invoke wire.** Each capability method invocation on the worker side posts a `WorkerReverseRequest` (`{ id, kind: "invoke-parent", interface, method, args }`) and parks a promise on the dispatcher's pending-reverse table keyed by id. The parent's proxy routes the frame to `grants.get(request.interface)?.invoke(request.method, request.args)`; the return value (or throw) posts back a `WorkerReverseResponse` (`{ id, kind: "ok-parent" | "error-parent", ... }`) the dispatcher correlates against the pending table. A hung reverse-invoke rejects after a bounded timeout (`reverseInvokeTimeoutMs`, default 5000 ms) — a parent that fails to reply surfaces as a per-call error, not a leak.

**Error propagation.** A capability adapter that throws (a bad argument, a capability-layer exception) posts an `error-parent` frame carrying the flat `message` + `name` shape ordinary JS `Error`s expose; the worker's proxy re-throws an `Error` with the same `name` (`AdapterError`, `TypeError`, ...) so the extension's `try` / `catch` can pattern-match on error class as if the capability had run in the same realm. Structured-clone-hostile throws degrade to a plain `Error` on the worker side rather than losing the failure entirely.

**Trusted-realm path.** Capabilities in trusted-realm mode are ambient — the extension shares the parent's realm and reaches the same objects the parent could. `loadHostComponent`'s `grants` option is silently ignored on the trusted-realm path; a caller that wants a consistent grant surface across isolation modes provides the same adapters via BOTH `grants` AND its own module-level seam for the trusted-realm case. Portable-wasm's browser-fallback path inherits whichever isolation the fallback resolves to (trusted-realm or worker) — the `grants` field flows through to the worker fallback and is ignored on the trusted-realm fallback.

**Enforcement composition.** This is where the [D-013](./decisions.md#d-013) mount-time capability check gates which capabilities the parent will grant — a capability not on the extension's `capabilities.required` list, or not on the mount-time grant, should not appear in the `grants` map the caller passes. The runtime does not currently re-check `capabilities.required` against `grants` at load time (that's a caller responsibility); a Phase-4+ tightening will add cross-checking so a grant of an interface the manifest does not declare fails at load rather than at first reverse-invoke.

**What is NOT shipped in this wave.** Componentize-js portable-wasm mode does NOT grow capabilities — componentize-js has its own capability-import story for the wasm side, and that integration is Phase-4+. (The Rust-side registry polymorphism stayed deferred through the capability-granting wave and shipped speculatively 2026-08-08 — see the `ComponentImplementation` section above and `crates/wasmos-ui-runtime-core/README.md`.)

The worked example is `examples/js-host-log/extension-audit.mjs` + `consumer-audit.mjs` — the extension implements `wasmos:log/log-with-audit@0.1.0`, imports the granted `audit-sink`, and every log write reverses through `postMessage` to append to the parent's audit array. One e2e test asserts the round-trip against a real Node `worker_threads` boundary.

## The generator story

D-019 §Follows-from originally listed a `gen-protocol --target js-host-component` codegen path as the Phase-1 delivery — a new emitter that produced validators + adapter for each WIT world alongside the existing canonical-ABI + JS-bindings paths.

That path was reconsidered during Phase-1 landing. The runtime-library seam (`@wasmos/host-component` as a hand-rolled library that consumes the existing `@wasmos/protocol`-generated bindings rather than adding a new emitter) turned out to be substantially simpler:

- **One less codegen path to maintain.** The `gen-protocol` pipeline already emits canonical-ABI shims and JS bindings; adding a third emitter would have meant a third set of tests, a third set of golden files, and a third set of "what does this generator do when the WIT includes a resource that's used across multiple worlds" edge cases.
- **The Phase-1 world is small.** `wasmos:log/log-implementer@0.1.0` has one function with one enum argument and one string argument. Hand-rolling the descriptor is 30 lines including comments; generating the same 30 lines would have cost more.
- **The extension mechanism scales.** `registerWorldDescriptor` lets a downstream package register additional worlds' descriptors without editing the runtime. A Phase-2+ landing that DOES want ahead-of-time TypeScript declarations tailored to the JS-host-component pattern can produce them by generating calls to `registerWorldDescriptor` (or by producing a `.d.ts` for the `HostAdapter` return shape); the runtime does not have to change.

The simpler seam won for Phase-1. If a future need arises — perhaps a marketplace loader that validates hundreds of manifests at once wants a compile-time-produced descriptor to skip runtime introspection, or an IDE wants TypeScript declarations for each world's `HostAdapter.methods` shape so the extension author gets autocomplete on `.invoke("<method>", ...)` — the codegen path opens back up. The runtime library and the generator are not mutually exclusive; they are two seams at different points on the same design axis.

## The sandbox framing

This section quotes D-019 §"The sandbox framing" nearly verbatim and expands it. The framing is load-bearing: the entire messaging around "should JavaScript extensions be treated as second-class citizens?" resolves on it.

For **first-party** JavaScript running in the browser, WebAssembly's sandbox is not the primary benefit. The browser's own security model — Same-Origin Policy, CSP, CORS, permission prompts, site isolation — already enforces the top-level boundary, and both JavaScript and WebAssembly ultimately execute inside it. If a page's JavaScript can call `fetch`, `localStorage`, and `document.querySelector`, a Wasm module composed with those imports can effectively do the same. The framing therefore is:

> **Wasm adds an additional sandbox. JavaScript behaves exactly as it normally does in the browser.**

Not: "JavaScript doesn't get the sandbox." A JS-implemented Vela extension is not less safe than the JavaScript already running in the browser page it participates in — it is exactly the same trust model. The developer opts into Wasm's additional isolation properties (stronger capability isolation, no ambient authority, portability across hosts) when their application's requirements warrant it, not on day one.

For **third-party / marketplace** JavaScript, the story is different. A malicious or buggy plugin loaded into the application's realm can monkey-patch globals, inspect objects, modify prototypes, and reach any ambient browser API. This is exactly the case where worker-isolation OR portable-wasm becomes the right default. The WIT capability model does the heavy lifting even before the isolation choice: a JavaScript extension programmed against generated capability imports never sees `window` / `document` / `fetch` / `navigator` as ambient globals; it sees only what the WIT world imports (`storage` / `logger` / `database` / `http` / `scheduler`). That programming-model discipline is a real risk reduction even in trusted-realm mode — an extension that never TYPES `window` never TOUCHES `window`, and a code review that sees only WIT-derived imports is a much easier code review than one where the extension might reach anywhere in the ambient surface.

The second load-bearing framing is the systems-language boundary:

> **Vela does not require a systems language for application development. Systems languages are required only when implementing or modifying system-level mechanisms whose correctness, isolation, or performance depends on direct control over memory and execution.**

The layering rule is symmetric across languages:

| Layer | JavaScript | Rust / C |
|---|---|---|
| Application logic (business rules, forms, workflows) | first-class implementation | permitted but unnecessary |
| UI + interaction | first-class implementation | permitted via Wasm |
| Extension of platform capabilities (implementing a WIT world) | **first-class** — the D-019 addition | first-class (existing Wasm path) |
| Consumption of granted capabilities | first-class | first-class |
| Composing components | first-class | first-class |
| Runtime / scheduler internals | not permitted | **required** |
| Memory allocator, GC, JIT | not permitted | **required** |
| Transport layer (canonical ABI, wire codecs) | not permitted | **required** |
| Kernel-adjacent primitives (isolate, wake, place) | not permitted | **required** |

The rule is not exclusion — it is the exact analogue of the Linux distinction between "an application that uses sockets" (any language) and "code that changes the TCP stack" (systems languages). D-019 property 5 states the rule; the table names the layers.

The closed-alternative "only Rust / systems languages can implement WIT interfaces; JavaScript participates only as a consumer" is rejected explicitly. WIT is a language-neutral contract; asserting a language monopoly on the implementation side breaks that neutrality and shuts JavaScript developers out of extending the platform through its own architectural surface.

The closed-alternative "ship both modes, but present the Wasm mode as the 'safe' one and the direct JS mode as unsafe" is rejected as messaging. The direct-JS mode is exactly as safe as ordinary browser JavaScript — no more, no less. Presenting it as "unsafe" implies that opting into it degrades the security posture of an application that would otherwise have used browser JS anyway; that framing is false. The honest framing is "Wasm adds a sandbox on top of what the browser already provides."

## Marketplace scenario

The Phase-1 landing does not include a marketplace. The marketplace channel is a cross-repo landing (probably WasmOS-side, not Vela-side) — the audit records, capability-manifest enforcement, and isolation-policy defaults per marketplace tier are not this document's scope. This section describes the SHAPE the marketplace's extensions must fit so future work has a target.

**Authoring.** An extension author writes a JavaScript module implementing a WIT world. The module is plain JS — no `componentize-js`, no Wasm toolchain, no framework. The author writes a `wasmos-extension.json` next to the module. The manifest declares `world`, `entrypoint`, `target: "browser-js"`, `isolation: "worker"` (the marketplace default), and `capabilities.required` (the list of WIT interfaces the extension will import).

**Packaging.** The marketplace's `vela pack` (or equivalent) reads the manifest, validates it against `WASMOS_EXTENSION_MANIFEST_SCHEMA`, snapshots the entrypoint plus any relative assets it references, and produces a signed bundle. `vela pack --lint` runs `parseManifest` and rejects the bundle if the manifest is malformed. If the extension declares `isolation: "portable-wasm"`, `vela pack` also runs `componentize-js` and includes the produced `.wasm` in the bundle.

**Publishing.** The bundle is uploaded to the marketplace. The marketplace catalogs the extension's `world`, `capabilities.required`, and signature. Users browsing the marketplace see the capability requirements up front — an extension that requires `wasmos:filesystem/directory@0.1.0` reads "This extension requires filesystem directory access."

**Installation.** The user installs the extension. The application's [D-013](./decisions.md#d-013) mount-time capability check runs: the marketplace's bundle envelope carries the extension's `capabilities.required`; the mount site checks the user's grant against that list. A missing grant blocks the install with a targeted error (which capability, why it's required, whether the user can grant it). Approved installs write a `RegistryHandle` to persistent state.

**Execution.** At extension activation, `loadHostComponent` runs against the manifest, the worker spawns, the dispatcher bootstraps, capabilities are injected on the `WorkerBootstrap` message. From the consumer's perspective, `registry.lookup("wasmos:log/log@0.1.0")` returns a `ComponentImplementation` — polymorphism does not care that this one happens to be a marketplace-sourced JS host component running in worker isolation.

**Audit + revocation.** The [D-015](./decisions.md#d-015) `RuntimeAuth` boundary logs every `authorize` call the extension makes against injected capabilities — the same log a Wasm component would emit. A user revoking a capability grant triggers a re-mount: the loader tears down the extension's worker, drops the registry entry, and re-mounts with the reduced capability set (or refuses the re-mount if the reduced set no longer satisfies `capabilities.required`, throwing a `CapabilityRevokedError` the calling UI surfaces as "This extension can no longer run"). Revocation is not a soft failure — the extension does not "run in a degraded mode with fewer capabilities"; it either satisfies the current grant or it doesn't run.

None of the above is Phase-1 scope. The Phase-1 shipped surface makes the marketplace shape POSSIBLE without pretending to have shipped the marketplace itself.

## Interop with the rest of Vela

JS host components compose with the rest of the Vela architecture without special-casing. A downstream document ([vela-framework.md](./vela-framework.md), the various sibling specs) does not need a "if JS host component ..." branch; the interop is uniform because polymorphism is uniform.

- **[D-014](./decisions.md#d-014) progressive reactivity.** A JS extension IS an ordinary JS module. `vela.derive`, `vela.effect`, and `vela.compute` work over its exports the same way they work over any imported JavaScript. A reactive expression that reads from an extension's exported observable (or an extension that IS a reactive computation) fits without ceremony. The trusted-realm mode makes this seamless — the extension shares the reactive graph with the host page. The worker mode requires a bridge (the worker cannot see the parent's reactive graph directly; the extension exports a WIT surface, the parent's reactive code invokes through the adapter, and the postMessage round trip becomes an async dependency), which is well-typed but no longer synchronous.
- **[D-015](./decisions.md#d-015) authorization.** An extension's `authorize` calls flow through the same `RuntimeAuth` boundary a Wasm component's calls do. The WIT interface hides the difference — a component that calls `runtime.authorize(action, resource)` gets the same answer whether the extension is Wasm, JS in trusted-realm, JS in a worker, or JS-compiled-to-Wasm. See [vela-auth.md](./vela-auth.md) for the boundary's shape.
- **[D-016](./decisions.md#d-016) FortuneCookie.** The extension's `capabilities.required` compiles to the same `Authority` records D-016 uses everywhere else. An extension that declares `["wasmos:storage/kv@0.1.0", "wasmos:log/log@0.1.0"]` receives `Authority` records covering the two interfaces; the FortuneCookie provider mediates against those records exactly as it mediates against records emitted by a Wasm component's manifest. See [vela-fortunecookie-integration.md](./vela-fortunecookie-integration.md) for the integration.
- **[D-017](./decisions.md#d-017) policy DSL.** The policy DSL compiles to authority shapes. Those authority shapes are the same authority shapes the extension's `capabilities.required` compiles to. A policy that says "extensions in the `analytics` tier may read `dataset.query` but not write to `storage.kv`" applies uniformly across implementation strategies — the enforcement point does not vary by whether the underlying implementation was Wasm or JS. The policy operates against Authority records, not against implementation objects.
- **[D-018](./decisions.md#d-018) dataset + visualization.** A JS-implemented `wasmos:dataset/dataset@0.1.0` provider is legal alongside a DuckDB-Wasm-implemented one. A consumer that binds a D3 view (per [vela-d3-integration.md](./vela-d3-integration.md)) to `wasmos:dataset/dataset@0.1.0` does not know which provider answered. Two providers registered against two different interface identifiers can serve two different queries in the same page — the polymorphism composes.

The compositional property is that WIT is the seam. Every cross-decision integration point above interoperates through a WIT interface identifier, not through a language identity or a `ComponentImplementation.kind` check. New implementation strategies (a Phase-3 `remote` variant that spans a WebSocket, a Phase-4+ WebRTC-backed component that lives in a peer browser) drop into the same registry without changing a single consumer.

## Landing history and what's deferred

The Phase-2 landing (shipped 2026-08-07) wires `isolation: "worker"`. The wire shape is documented in [§The worker dispatcher wire shape](#the-worker-dispatcher-wire-shape); the internal module layout is not this document's concern.

The Phase-3 landing (shipped 2026-08-07) wires `isolation: "portable-wasm"` — the loader falls back to trusted-realm or worker for the browser realm, the pack script (`scripts/pack-portable.mjs`) runs `componentize-js` when the extension author has installed it, and `HostComponent.wasmArtifact` surfaces the sidecar URL for downstream deployment tooling. componentize-js remains an optional peer dependency.

Running the `.wasm` sidecar under a non-browser host (Wasmtime / WAMR / Nanos) is a follow-up landing that sits OUTSIDE `@wasmos/host-component` — the sibling non-browser host crates own the wasm-component instantiation seam. Phase-3 produces the artefact; downstream code consumes it.

The Phase-4 JSPI adapter (shipped 2026-08-08) is an ergonomic optimization for browsers that support JavaScript Promise Integration. It lets a synchronous-shaped Wasm caller invoke an async JS host component without explicit `future` / `pollable` plumbing on the caller side. The WIT contract does not change; JSPI is a transport-level optimization the adapter uses when available and falls back from otherwise. Making JSPI a hard requirement was rejected as a closed alternative in [D-019](./decisions.md#d-019) — the deployment surface narrows too far.

**Loader opt-in.** `loadHostComponent(manifestUrl, entrypointBase, { jspi: true })` — the caller flips the switch. When the browser exposes both `WebAssembly.Suspending` and `WebAssembly.promising`, the loader wraps the resulting `HostAdapter` (trusted-realm dynamic-import OR worker-proxy) with `createJspiAdapter` from `@wasmos/host-component/jspi` and returns a `JspiAdapter` (structurally compatible with `HostAdapter` — same `world` / `interfaceId` / `methods` / `invoke` surface, plus a `.suspendingImports` map of method-name → `WebAssembly.Suspending` value and a `.jspi: true` discriminant). The returned `HostComponent.jspi: boolean` is the reified indicator so consumers can inspect whether the JSPI path is active without probing the adapter's shape.

**Fallback is silent-with-warning.** When JSPI is unavailable at load time (`jspiAvailable()` returns `false` — the ambient `WebAssembly` global lacks either constructor), the loader logs via `LoadHostComponentOptions.logMessage` (defaults to `console.warn`) and returns the plain `HostAdapter` with `HostComponent.jspi === false`. Callers who need stricter behaviour — refusing to proceed when JSPI is absent — check `jspiAvailable()` themselves BEFORE calling the loader and pick a different path when it returns `false`. Extensions consuming the adapter directly get the same `JspiUnavailableError` from `createJspiAdapter` when JSPI is absent; the loader's silence is a caller convenience, not a contract-level obligation.

**Portable-wasm mode is a no-op with warning.** `loadHostComponent(..., { jspi: true })` under `isolation: "portable-wasm"` logs the reason and drops the option before dispatching to the browser-fallback path. componentize-js's own async model — the promising boundary its embedded JS engine already installs — sits above where the JSPI adapter would inject; wrapping again would violate the layering. When componentize-js grows first-class JSPI integration (a Phase-4+ landing), the loader's portable-wasm path picks it up automatically.

**Cross-engine reality.** [D-012 §"Cross-engine JSPI landing (2026-08-06)"](./decisions.md#d-012) verified that `WebAssembly.Suspending` and `WebAssembly.promising` ship AND are functional on all three engines Playwright bundles — chromium 141, firefox 153, and webkit 26.5 — including inside SharedWorker global scope. The Phase-4 adapter inherits the same cross-engine posture. `tests/browser/host-component-jspi.spec.ts` (9 tests × 3 engines) exercises the adapter path end-to-end on each engine: a hand-crafted 66-byte core-Wasm module whose `WebAssembly.promising`-wrapped export calls the `WebAssembly.Suspending`-wrapped host import, delivered by the JSPI adapter's `.suspendingImports` map.

The Phase-4+ LSP integration adds code actions for the [wasmmachine-vscode.md](./wasmmachine-vscode.md) extension: "extract this JS module to a host component," "author a `wasmos-extension.json` for this world," "lint the manifest against `WASMOS_EXTENSION_MANIFEST_SCHEMA`."

The marketplace channel is a cross-repo landing — audit records for third-party extensions, capability-manifest enforcement at install time, isolation-policy defaults per marketplace tier. Probably WasmOS-side, not Vela-side. The marketplace shape is documented in [§Marketplace scenario](#marketplace-scenario) so future work has a target.

The full deferred list lives in [PLAN §14.7](../PLAN.md); this document is not the schedule.

## Cross-links

- **[D-001](./decisions.md#d-001)** — capsule ↔ browser boundary. The JS host component runs on the browser side; the polymorphic registry lives at the boundary.
- **[D-002](./decisions.md#d-002)** — Vela component on-disk shape. The extension bundle is a peer form; the manifest is what tells the loader which shape applies.
- **[D-013](./decisions.md#d-013)** — mount-time capability check. `capabilities.required` in the manifest feeds this check unchanged; the enforcement point does not vary by implementation strategy.
- **[D-014](./decisions.md#d-014)** — progressive reactivity. `vela.derive` / `vela.effect` / `vela.compute` work over JS host component exports in trusted-realm mode; the worker mode makes the dependency asynchronous but preserves the shape.
- **[D-015](./decisions.md#d-015)** — authorization. Extension `authorize` calls flow through `RuntimeAuth`; the interface hides the implementation strategy.
- **[D-016](./decisions.md#d-016)** — FortuneCookie. `capabilities.required` compiles to `Authority` records; the provider mediates uniformly.
- **[D-017](./decisions.md#d-017)** — policy DSL. Compiles to the same `Authority` shape; policies apply uniformly across implementation strategies.
- **[D-018](./decisions.md#d-018)** — dataset + visualization. JS-implemented providers are legal alongside DuckDB-Wasm ones; polymorphism composes.
- **[D-019](./decisions.md#d-019)** — the decision this document companions.
- **[PLAN §14.7](../PLAN.md)** — the delivery schedule for the three shipped phases.
- **[vela-framework.md](./vela-framework.md)** — the overall Vela framework shape.
- **[vela-strategy.md](./vela-strategy.md)** — the ecosystem strategy the host-component runtime slots into.
- **[vela-progressive-reactivity.md](./vela-progressive-reactivity.md)** — the reactivity primitive JS host components integrate with.
- **[vela-auth.md](./vela-auth.md)** — the authorization surface JS host components consume through.
- **[vela-fortunecookie-integration.md](./vela-fortunecookie-integration.md)** — the concrete provider `capabilities.required` mediates against.
- **[vela-d3-integration.md](./vela-d3-integration.md)** — the visualization interop path when the underlying provider is a JS host component.
- **`packages/host-component/README.md`** — the terse package README this document is the deep dive for.
- **`examples/js-host-log/README.md`** — the Phase-1 worked example this document grounds against.
