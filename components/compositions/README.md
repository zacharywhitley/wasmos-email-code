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

## Composition — working end-to-end

The `wasi-browser-*` components are all `no_std` + talc allocator,
so no wasi-libc links in.  Composition against the native-shape
`detect.composed.wasm` succeeds cleanly.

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

Verified result: 1.45 MB artifact with these clean imports:

- `wasmos:browser/{console, opfs, fetch, env, clock, crypto}` —
  the 6 JS primitive seams.  Satisfied by `@wasmos/browser-primitives`.
- `wasi:io/poll@0.2.12` + `wasi:clocks/wall-clock@0.2.12` — small
  remainder from internal component model references.  Also provided
  by the browser pipeline (via wasi-browser-* exports when fed
  back in future compositions).
- `host:onnx-runtime/runtime@0.1.0` — cognition's own extension.
  Satisfied by cognition's existing JS router.

Export: `tegmentum:ai/vision` — detect's own capability contract,
unchanged.

## Phase 3.1 completion status

- ✅ wac composition succeeds end-to-end.
- ✅ Output artifact validates (`wasm-tools component wit` prints
  the full WIT without error).
- ⏳ Browser-side smoke test — wire the output into `web-vela`'s
  cognition-detect panel via `@wasmos/browser-primitives` +
  cognition's `host:onnx-runtime` provider.  That's Phase 3.2.

## Historical: the no_std conversion

Rust cdylibs targeting `wasm32-wasip2` link wasi-libc, which brings
`wasi:*@0.2.6` as internal imports.  When composed with a `@0.2.12`
app, wac sees two different wasi:* resource identities (one from
wasi-libc, one from the app) and refuses to validate.

Fix: `no_std` with talc as the allocator + an inline `cabi_realloc`
export.  All six components ship this.  Prerequisite dep bumps:
wit-bindgen 0.33 → 0.62 (0.33 lacks `@since` parse; 0.42 doesn't
emit no_std-friendly code for resource-heavy interfaces; 0.62's
`default-features=false` + `features=["macros","realloc","bitflags"]`
is the sweet spot).
