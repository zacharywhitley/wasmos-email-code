// Browser bundle shim for `@bytecodealliance/jco`.
//
// `@tegmentum/wasi-polyfill`'s `chunk-*.js` has
// `await import('@bytecodealliance/jco')` inside `introspect()` (used by
// `generateManifest` / `introspectFile`), a code path the counter
// workload never reaches. But esbuild still statically resolves the
// dynamic-import specifier at bundle time, so we alias it here.
//
// Any code path that actually reaches this shim fails loud with a clear
// diagnostic — silent no-ops would allow undefined-property crashes to
// mask the real problem.

function unavailable(name) {
  return () => {
    throw new Error(
      `browser-shim/jco: ${name}() is unavailable in the browser bundle. ` +
        "@bytecodealliance/jco pulls in a large Node-only dependency chain; " +
        "the counter workload's browser flow doesn't touch it. If you see " +
        "this error, an introspect / manifest / transpile code path is " +
        "being invoked that shouldn't be reachable.",
    );
  };
}

export const componentWit = unavailable("componentWit");
export const transpile = unavailable("transpile");
export const generateGuestTypes = unavailable("generateGuestTypes");

export default {
  componentWit,
  transpile,
  generateGuestTypes,
};
