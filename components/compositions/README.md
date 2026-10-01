# compositions/ — wac recipes for the browser-WASI arc

Each `.wac` file composes an application artifact (e.g. a
cognition composed `.wasm`) with the wasi-browser-* implementor
components, producing a single `.wasm` that imports ONLY the
small `wasmos:browser-*` primitive set + any application-specific
imports (host:onnx-runtime, host:artifact-service, etc.).

The output artifact is what cognition's browser lane boots via
wasmcm-runtime-guest: it imports the primitives (resolved by
`@wasmos/browser-primitives` JS) + the app-specific hosts
(resolved by cognition's existing routers like
host-onnx-runtime-impl).

## Composition skeleton

```wac
package wasmos:composed;

// 1. Instantiate the WASI implementor components.
let io  = new wasmos:wasi-browser-io { ... };
let cli = new wasmos:wasi-browser-cli { ... };
let fs  = new wasmos:wasi-browser-fs {
    "wasi:io/streams@0.2.12":                     io["wasi:io/streams@0.2.12"],
    "wasmos:wasi-browser-internal/stream-factory@0.1.0":
                                                  io["wasmos:wasi-browser-internal/stream-factory@0.1.0"],
    ...
};
let clocks = new wasmos:wasi-browser-clocks { ... };
let random = new wasmos:wasi-browser-random { ... };

// 2. Instantiate the application component, resolving every
//    wasi:* import against the wasi-browser-* exports above.
let app = new application:artifact {
    "wasi:cli/environment@0.2.12":    cli["wasi:cli/environment@0.2.12"],
    "wasi:cli/exit@0.2.12":           cli["wasi:cli/exit@0.2.12"],
    "wasi:cli/stdin@0.2.12":          io["wasi:cli/stdin@0.2.12"],
    "wasi:cli/stdout@0.2.12":         io["wasi:cli/stdout@0.2.12"],
    "wasi:cli/stderr@0.2.12":         io["wasi:cli/stderr@0.2.12"],
    "wasi:cli/terminal-input@0.2.12": cli["wasi:cli/terminal-input@0.2.12"],
    // ... etc for all 10 wasi:cli exports
    "wasi:clocks/wall-clock@0.2.12":  clocks["wasi:clocks/wall-clock@0.2.12"],
    "wasi:io/streams@0.2.12":         io["wasi:io/streams@0.2.12"],
    "wasi:io/error@0.2.12":           io["wasi:io/error@0.2.12"],
    "wasi:filesystem/types@0.2.12":   fs["wasi:filesystem/types@0.2.12"],
    "wasi:filesystem/preopens@0.2.12": fs["wasi:filesystem/preopens@0.2.12"],
    "wasi:random/random@0.2.12":      random["wasi:random/random@0.2.12"],
};

// 3. Export the app's own exports as the composition's exports.
export app["tegmentum:ai/..."];
```

## Classify pilot

File: `classify-litert.wac` composes
`wasi-nn-image-classify-litert.composed.wasm` (native variant,
imports wasi:*@0.2.12 directly) with the wasi-browser-* set.

Expected output imports:
  * `wasmos:browser/env@0.1.0`
  * `wasmos:browser/console@0.1.0`
  * `wasmos:browser/clock@0.1.0`
  * `wasmos:browser/opfs@0.1.0`
  * `wasmos:browser/crypto@0.1.0`
  * `host:onnx-runtime/runtime@0.1.0`  (app-specific; cognition routes)
  * `wasmos:image/*`                   (app-specific; wasmos-image-impl routes)

Expected output exports:
  * `tegmentum:wasi-nn-image-classify-smoke/tester`

## Attempted composition — known blocker

File: `detect-browser.wac` + the invocation at the bottom of this
README was first attempt.  It fails with:

```
type mismatch for import `wasi:cli/stdin@0.2.6`
  type mismatch in instance export `input-stream`
  resource types are not the same
```

Root cause: every `wasi-browser-*` component is a Rust cdylib
compiled against `wasm32-wasip2`, which links wasi-libc.  wasi-libc
pulls in `wasi:*@0.2.6` as *internal* imports.  Those internal
imports are meant to be satisfied by the HOST at runtime, not by
other components during composition.  `wac compose` sees them,
tries to auto-wire via name, and hits a resource-identity mismatch.

Two realistic resolutions (next session):

1. **Build wasi-browser-\* as `no_std` + custom allocator** so no
   wasi-libc links in.  Removes the `@0.2.6` baggage.  Non-trivial
   — needs `#[global_allocator]` + `#[panic_handler]` + probably a
   tiny bump allocator.
2. **Use `wac plug` with explicit import filtering** — identify
   each wasi-libc-internal import and leave it as an outer import.
   Simpler but requires the composition tooling to support
   per-interface filtering.

Either way, the resource-type unification works *within* our
`wasi-browser-*` set (verified: `wac plug` of io+fs succeeds).
The problem is composing against a native-shape app artifact
that already uses `@0.2.12` while our Rust components also carry
`@0.2.6` imports from wasi-libc.

Trying the invocation yourself:

```
cd wasmos/components/compositions
wac compose \
    --dep wasmos:wasi-browser-io=../target/wasm32-wasip2/release/wasi_browser_io.wasm \
    --dep wasmos:wasi-browser-cli=../target/wasm32-wasip2/release/wasi_browser_cli.wasm \
    --dep wasmos:wasi-browser-fs=../target/wasm32-wasip2/release/wasi_browser_fs.wasm \
    --dep wasmos:wasi-browser-clocks=../target/wasm32-wasip2/release/wasi_browser_clocks.wasm \
    --dep wasmos:wasi-browser-random=../target/wasm32-wasip2/release/wasi_browser_random.wasm \
    --dep root:detect-composed=~/git/cognition/dist/detect.composed.wasm \
    detect-browser.wac \
    -o /tmp/detect-via-wit-components.wasm
```

The next-session commit path:
  1. Convert wasi-browser-\* to `no_std` to shed wasi-libc.
  2. Re-run the compose; verify validator passes.
  3. Smoke-test the output in `wasmos-browser` with the
     `@wasmos/browser-primitives` JS side.
