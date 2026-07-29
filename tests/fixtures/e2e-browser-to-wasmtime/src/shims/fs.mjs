// Browser bundle shim for `node:fs/promises` / `fs/promises`.
//
// Sources of the offending static/dynamic imports:
//
//   * `~/git/wit-js-bindgen/examples/wasmos-embedder/src/wasmcm-runtime-guest-loader.mjs`
//     statically imports `readFile` for a helper (`readRuntimeGuestBytes`)
//     the browser flow never calls — the browser main file loads bytes via
//     `fetch()` and hands them to `bootRuntimeGuest(bytes)` directly.
//   * `@tegmentum/wasi-polyfill/dist/chunk-*.js` has `await import('fs/promises')`
//     inside its `introspectFile` / `writeManifest` helpers — neither is
//     reachable from the counter workload (introspection isn't invoked, no
//     manifest is written), but esbuild still has to resolve them.
//
// esbuild in `platform: 'browser'` cannot resolve `node:*` builtins nor the
// bare `fs/promises` alias, so the build config aliases both specifiers to
// this file. We export a small surface of throwing stubs — if a code path
// ever reaches one we want a loud, obvious diagnostic rather than silent
// corruption. Kept as an ES module with named + default exports because
// wasi-polyfill uses both call shapes (`fs.readFile`, `fs.writeFile`).

function unavailable(name) {
  return () => {
    throw new Error(
      `browser-shim/fs: ${name}() is unavailable in the browser bundle. ` +
        "Load bytes via fetch() instead. This shim aliases node:fs/promises " +
        "so unused static/dynamic imports in wasi-polyfill and the shared " +
        "runtime-guest loader don't break bundling.",
    );
  };
}

export const readFile = unavailable("readFile");
export const writeFile = unavailable("writeFile");
export const stat = unavailable("stat");
export const readdir = unavailable("readdir");
export const mkdir = unavailable("mkdir");
export const open = unavailable("open");

// Default export mirrors Node's `fs/promises` shape enough that
// `import fs from 'fs/promises'; fs.readFile(...)` also throws with our
// clear message instead of TypeError-ing on undefined.
export default {
  readFile,
  writeFile,
  stat,
  readdir,
  mkdir,
  open,
};
