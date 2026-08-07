# examples/js-host-log — D-019 Phase-1 worked example

A JavaScript module implementing `wasmos:log/log-implementer@0.1.0`,
loaded + registered + invoked through `@wasmos/host-component`
without compiling anything through `componentize-js` and without
shipping a `.wasm` binary. Runs under Node; the same code path
works in the browser when the manifest + entrypoint are served over
`http(s)://`.

## What each file is

- **[`wasmos-extension.json`](./wasmos-extension.json)** — a real
  Phase-1 manifest. Declares `name`, `world`
  (`wasmos:log/log-implementer@0.1.0`), `entrypoint`
  (`./extension.mjs`), `target: browser-js`,
  `isolation: trusted-realm`, and the one `capabilities.required`
  entry (`wasmos:log/log@0.1.0`).
- **[`extension.mjs`](./extension.mjs)** — a ~30-line JS module
  implementing the log world. Exports a `write(level, message)`
  function the `HostAdapter` picks up, a `writeLog` direct-invoke
  helper for tests, a `createExtension(context)` factory the
  Phase-2+ loader can call, and an in-memory `ringBuffer` a caller
  reads to see what was logged. Also mirrors to `console[level]`
  so a developer running the consumer from a terminal sees output.
- **[`consumer.mjs`](./consumer.mjs)** — loads the manifest via
  `loadHostComponent`, registers the resulting implementation
  against a `HostComponentRegistry` keyed on
  `wasmos:log/log@0.1.0`, invokes the `write` method at each of
  the four severity levels through the registry, prints the ring
  buffer. Can be run directly (`node consumer.mjs`) or invoked
  from the sibling vitest suite.
- **[`test/consumer.test.mjs`](./test/consumer.test.mjs)** —
  imports `main` from `consumer.mjs` and asserts on the ring
  buffer's contents. Hermetic Node execution; no browser rig.

## Developer workflow

**1. Author the extension.** Write a plain ES module. Export the
functions the WIT world declares. For the log world that means one
function: `write(level, message)`.

**2. Declare its shape.** Author a `wasmos-extension.json` next to
the module. The manifest carries `world` (which WIT world the
module implements), `entrypoint` (relative path), `target`
(`browser-js` in Phase-1), `isolation` (`trusted-realm` in
Phase-1), and the capabilities the extension needs granted.

**3. Load + register.** Consumer code imports `loadHostComponent`
from `@wasmos/host-component`, fetches the manifest, gets back a
`HostComponent` with a validated adapter and a polymorphic
`ComponentImplementation`. Register the implementation against a
`HostComponentRegistry` keyed on the WIT interface identifier.

**4. Invoke.** The adapter enforces the WIT-declared shape on every
call — the log world's `level` enum + `string` message get the
same validation a Wasm caller's canonical-ABI trap would surface.
A downstream caller looks the implementation up through the
registry, not through the extension author's module reference.

No wasm compilation. No embedded JS runtime. No bundler. Just a
WIT-typed adapter around a plain ES module.

## Run it

```sh
# From this directory
node consumer.mjs

# Or run the hermetic vitest fixture from the workspace root
pnpm -F @wasmos/example-js-host-log test
```

## What this example does NOT cover

- Worker-isolated extensions (Phase-2). A manifest with
  `isolation: "worker"` currently throws
  `UnsupportedIsolationError` at load time.
- Portable-wasm extensions (Phase-3). A manifest with
  `isolation: "portable-wasm"` throws the same error.
- Async WIT surfaces (Phase-4+). The log world's `write` is
  synchronous.
- Capability injection through a mediated boundary. Phase-1
  captures `capabilities.required` in the manifest but does not
  yet mediate the grant — the trusted-realm path is direct
  in-realm invocation.
