// JS-side providers for opencv.runtime.wasm's 17 wasi:*@0.2.6 imports.
//
// The runtime-guest routes each imported interface's calls into a
// JS closure we register via `driver.registerHostProvider(iface,
// funcCount)` + `driver.registerRouter(handle, closure)`. Each closure
// takes (funcIndex, argsFrame) and returns a resultFrame — both
// are canonical byte-frames encoded per `codec.js` (mirror of
// wasm-cm's wasmcm-runtime-guest::codec).
//
// The func counts and orders here are pulled from opencv's baked
// WIT (via `wasm-tools component wit build/opencv.component.wasm`).
// wasi-sdk 33's wit-bindgen bakes a TRIMMED subset — only the
// methods opencv actually imports — which is why some interfaces
// have fewer methods than the full 0.2.6 spec. Keeping the func
// count and order in sync with that trimmed shape is load-bearing.
//
// Strategy:
//   * Runtime-critical impls (clocks, random) are REAL — opencv
//     genuinely calls these paths.
//   * stdio / env / exit are minimal — write to console, no-op on
//     env queries, throw on exit (rarely called in pure image ops).
//   * Filesystem-typed interfaces (types/preopens) return "not
//     found" or empty — opencv's compute ops don't hit disk.
//   * Resource lifecycle ([resource-drop]) is handled by the
//     runtime-guest itself; per-method routing only covers the
//     interface's declared functions.
//
// A router that gets called for an unexpected funcIndex throws with
// a descriptive message so a browser console shows exactly which
// wasi:* function opencv reached that we haven't implemented.

// Cognition split: shared ADT + `val` ctors from ./codec.js, fast-path
// byte-list helpers from ./opencv-codec-ext.js (both files, one wire
// format — see opencv-codec-ext.js header).
import { encodeFrame, val } from './codec.js';
import { Reader, readByteList } from './opencv-codec-ext.js';
import {
  makeCliEnvironmentRouter,
  makeCliExitRouter,
  makeClocksMonotonicRouter,
  makeClocksWallRouter,
  makeIoPollRouter,
  makeIoStreamsRouter,
  makeCliStdinRouter,
  makeCliStdoutRouter,
  makeCliStderrRouter,
  makeCliTerminalStdinRouter,
  makeCliTerminalStdoutRouter,
  makeCliTerminalStderrRouter,
  makeFilesystemPreopensRouter,
  makeFilesystemTypesRouter,
  makeMarkerInterfaceRouter,
  WASI_IO_POLL_FUNC_NAMES_OPENCV,
} from './wasi-plugins-bridge.js';

// ── Helpers ────────────────────────────────────────────────────────

function unreachableRouter(iface) {
  return (funcIndex, _args) => {
    throw new Error(
      `wasi: ${iface} func#${funcIndex} called but no provider impl (opencv likely started using a wasi path we haven't wired). ` +
      `Add an arm in wasi-routers.js.`
    );
  };
}

/**
 * Register a full set of providers on the given wasmos-browser driver.
 * Returns an array of {interfaceName, providerHandle} for use with
 * `driver.instantiateWithImports(componentHandle, imports)`.
 */
export function registerAllWasiProviders(driver, opts = {}) {
  const specs = getWasiProviderSpecs(opts);
  return specs.map(({ interfaceName, numFuncs, makeRouter }) => {
    const handle = driver.registerHostProvider(interfaceName, numFuncs);
    driver.registerRouter(handle, makeRouter());
    return { interfaceName, providerHandle: handle };
  });
}

/**
 * Return the WASI provider spec table in the shape
 * `@tegmentum/cognition`'s `WasmosBrowserInvoker` consumes
 * (`buildImportRouters: () => [{ interfaceName, numFuncs, makeRouter }]`).
 *
 * `registerAllWasiProviders` above wraps this + calls
 * `driver.registerHostProvider` / `driver.registerRouter` per entry
 * — used by call sites that boot the runtime-guest directly.  The
 * invoker takes over that registration when the caller routes
 * bootPipeline through it (see `opencv.js`), so it wants the raw
 * specs.
 */
export function getWasiProviderSpecs({ log = console.log, warn = console.warn } = {}) {
  return [
    // iface,                       funcCount, routerFactory
    // Type-only marker imports — instantiate errors with "not satisfied
    // by the caller" if any world-level import is missing, even a
    // zero-func type-only one. Interfaces starting with `local:opencv/`
    // and `tegmentum:common/` are pure types; the wasmcm/wasmos-runtime
    // markers here also carry only type declarations at the outer
    // boundary (their resources / methods get wired via the
    // runtime-guest's internal providers, not the caller-side ones).
    { interfaceName: 'local:opencv/types@0.1.0',          numFuncs: 0, makeRouter: () => makeMarkerInterfaceRouter('local:opencv/types@0.1.0') },
    { interfaceName: 'wasi:cli/environment@0.2.6',        numFuncs: 3, makeRouter: () => makeEnvironmentRouter() },
    { interfaceName: 'wasi:cli/exit@0.2.6',               numFuncs: 1, makeRouter: () => makeExitRouter() },
    { interfaceName: 'wasi:io/error@0.2.6',               numFuncs: 0, makeRouter: () => makeMarkerInterfaceRouter('wasi:io/error@0.2.6') },
    { interfaceName: 'wasi:io/poll@0.2.6',                numFuncs: 2, makeRouter: () => makePollRouter() },
    { interfaceName: 'wasi:io/streams@0.2.6',             numFuncs: 6, makeRouter: () => makeStreamsRouter({ log, warn }) },
    { interfaceName: 'wasi:cli/stdin@0.2.6',              numFuncs: 1, makeRouter: () => makeStdinRouter() },
    { interfaceName: 'wasi:cli/stdout@0.2.6',             numFuncs: 1, makeRouter: () => makeStdoutRouter() },
    { interfaceName: 'wasi:cli/stderr@0.2.6',             numFuncs: 1, makeRouter: () => makeStderrRouter() },
    { interfaceName: 'wasi:cli/terminal-input@0.2.6',     numFuncs: 0, makeRouter: () => makeMarkerInterfaceRouter('wasi:cli/terminal-input@0.2.6') },
    { interfaceName: 'wasi:cli/terminal-output@0.2.6',    numFuncs: 0, makeRouter: () => makeMarkerInterfaceRouter('wasi:cli/terminal-output@0.2.6') },
    { interfaceName: 'wasi:cli/terminal-stdin@0.2.6',     numFuncs: 1, makeRouter: () => makeTerminalNoneRouter('wasi:cli/terminal-stdin@0.2.6') },
    { interfaceName: 'wasi:cli/terminal-stdout@0.2.6',    numFuncs: 1, makeRouter: () => makeTerminalNoneRouter('wasi:cli/terminal-stdout@0.2.6') },
    { interfaceName: 'wasi:cli/terminal-stderr@0.2.6',    numFuncs: 1, makeRouter: () => makeTerminalNoneRouter('wasi:cli/terminal-stderr@0.2.6') },
    { interfaceName: 'wasi:clocks/monotonic-clock@0.2.6', numFuncs: 2, makeRouter: () => makeMonotonicClockRouter() },
    { interfaceName: 'wasi:clocks/wall-clock@0.2.6',      numFuncs: 1, makeRouter: () => makeWallClockRouter() },
    { interfaceName: 'wasi:filesystem/types@0.2.6',       numFuncs: 9, makeRouter: () => makeFsTypesRouter() },
    { interfaceName: 'wasi:filesystem/preopens@0.2.6',    numFuncs: 1, makeRouter: () => makePreopensRouter() },
  ];
}

// ── wasi:cli/environment — get-environment, get-arguments, initial-cwd ──
//
// Routed through @wasmos/wasi-plugins via
// `wasi-plugins-bridge.js::makeCliEnvironmentRouter`.  The pre-set
// OPENCV_IO_MAX_* env vars (opencv's `cv::imdecode` needs these or it
// trips `size.width <= CV_IO_MAX_IMAGE_WIDTH`) are threaded through
// the polyfill's `environment` config at
// `ensureOpencvPolyfill()` time.
//
// # Polyfill materialization
//
// `createStandardPolyfill` is async; the wasmos-browser
// `driver.registerHostProvider` + `driver.registerRouter` call
// chain we plug into is sync.  Bridge those via a module-scope
// cache seeded by `ensureOpencvPolyfill()` — callers MUST await
// that helper before calling `getWasiProviderSpecs()` (opencv.js's
// createSession does this in the pipeline-warmup step).

const OPENCV_ENV = {
  OPENCV_IO_MAX_IMAGE_WIDTH: '1073741824',
  OPENCV_IO_MAX_IMAGE_HEIGHT: '1073741824',
  OPENCV_IO_MAX_IMAGE_PIXELS: '1073741824',
};

let _polyfillImpls = null;

/**
 * Pre-materialize the wasi-plugins polyfill impls this module's
 * routers consume.  Idempotent — subsequent calls return the same
 * impls set.
 *
 * MUST be awaited before `getWasiProviderSpecs()` runs (which
 * happens synchronously inside WasmosBrowserInvoker's boot).
 * `opencv.js::createSession` orchestrates the ordering.
 */
export async function ensureOpencvPolyfill() {
  if (_polyfillImpls) return _polyfillImpls;
  const { createStandardPolyfill, buildWasiImpls } = await import(
    '@wasmos/runtime-guest-bridge'
  );
  const polyfill = await createStandardPolyfill({ environment: OPENCV_ENV });
  const { impls } = await buildWasiImpls(polyfill, [
    'wasi:cli/environment@0.2.6',
    'wasi:cli/exit@0.2.6',
    'wasi:clocks/monotonic-clock@0.2.6',
    'wasi:clocks/wall-clock@0.2.6',
    'wasi:io/poll@0.2.6',
    'wasi:cli/stdin@0.2.6',
    'wasi:cli/stdout@0.2.6',
    'wasi:cli/stderr@0.2.6',
    'wasi:cli/terminal-stdin@0.2.6',
    'wasi:cli/terminal-stdout@0.2.6',
    'wasi:cli/terminal-stderr@0.2.6',
    'wasi:filesystem/preopens@0.2.6',
    'wasi:io/streams@0.2.6',
    'wasi:filesystem/types@0.2.6',
  ]);
  _polyfillImpls = impls;
  return _polyfillImpls;
}

function _polyfillGetImports(iface, funcNameMap) {
  if (!_polyfillImpls) {
    throw new Error(
      `${iface}: polyfill impls not initialized. ` +
      'Call `await ensureOpencvPolyfill()` before `getWasiProviderSpecs()`.',
    );
  }
  const ifaceImpls = _polyfillImpls[iface];
  if (!ifaceImpls) {
    throw new Error(`${iface}: polyfill returned no impls for this interface`);
  }
  const wire = {};
  for (const [wireName, camelName] of Object.entries(funcNameMap)) {
    wire[wireName] = ifaceImpls[camelName];
  }
  return { getImports: () => wire };
}

function makeEnvironmentRouter() {
  const plugin = _polyfillGetImports('wasi:cli/environment@0.2.6', {
    'get-environment': 'getEnvironment',
    'get-arguments': 'getArguments',
    'initial-cwd': 'initialCwd',
  });
  return makeCliEnvironmentRouter(plugin);
}

function makeExitRouter() {
  const plugin = _polyfillGetImports('wasi:cli/exit@0.2.6', { exit: 'exit' });
  return makeCliExitRouter(plugin);
}

function makeMonotonicClockRouter() {
  const plugin = _polyfillGetImports('wasi:clocks/monotonic-clock@0.2.6', {
    now: 'now',
    resolution: 'resolution',
  });
  return makeClocksMonotonicRouter(plugin);
}

function makeWallClockRouter() {
  const plugin = _polyfillGetImports('wasi:clocks/wall-clock@0.2.6', {
    now: 'now',
    resolution: 'resolution',
  });
  return makeClocksWallRouter(plugin);
}

// wasi:cli/exit + wasi:clocks/{monotonic,wall}-clock — see the
// wasi-plugins-backed factories near the top of this file.

// ── wasi:io/poll — poll, pollable.ready ──
//
// Routed through @wasmos/wasi-plugins via the bridge.  Opencv only
// imports 2 of the 4 declared slots (pollable.ready then poll —
// pass WASI_IO_POLL_FUNC_NAMES_OPENCV to match the trimmed order).
// For opencv's compute-only workload no pollable is ever actually
// created; the wasi-plugins impl's default all-ready + all-indices
// semantics match cognition's prior hand-rolled behavior.

function makePollRouter() {
  const plugin = _polyfillGetImports('wasi:io/poll@0.2.6', {
    'poll': 'poll',
    '[method]pollable.ready': '[method]pollable.ready',
    '[method]pollable.block': '[method]pollable.block',
    '[resource-drop]pollable': '[resource-drop]pollable',
  });
  return makeIoPollRouter(plugin, { funcNames: WASI_IO_POLL_FUNC_NAMES_OPENCV });
}

// ── wasi:io/streams — input-stream.read / subscribe, output-stream.check-write / write / blocking-flush / subscribe ──
//
// Routed through wasi-plugins via the bridge.  Opencv's baked WIT
// imports 6 slots (see WASI_IO_STREAMS_FUNC_NAMES_OPENCV);
// wasi-plugins provides real impls that operate on its own
// globalStreamRegistry.  For opencv's compute-only workload the
// wire semantics match cognition's prior stub — opencv never
// invokes these methods on real handles, so both paths return
// closed/empty behavior.

function makeStreamsRouter(_opts) {
  const plugin = _polyfillGetImports('wasi:io/streams@0.2.6', {
    '[method]input-stream.read': '[method]input-stream.read',
    '[method]input-stream.subscribe': '[method]input-stream.subscribe',
    '[method]output-stream.check-write': '[method]output-stream.check-write',
    '[method]output-stream.write': '[method]output-stream.write',
    '[method]output-stream.blocking-flush': '[method]output-stream.blocking-flush',
    '[method]output-stream.subscribe': '[method]output-stream.subscribe',
  });
  return makeIoStreamsRouter(plugin);
}


// wasi:cli/{stdin,stdout,stderr} return `own<{input,output}-stream>`.
// Routed through wasi-plugins via the bridge; bridge's encoders emit
// TAG_OWN + a stable placeholder handle (0/1/2 POSIX-shaped).  Opencv
// never invokes the returned stream's methods (compute-only workload),
// so the placeholder is fine — a workload that actually reads/writes
// stdio would need the bridge extended with real streams-registry
// integration.
function makeStdinRouter() {
  const plugin = _polyfillGetImports('wasi:cli/stdin@0.2.6', { 'get-stdin': 'getStdin' });
  return makeCliStdinRouter(plugin);
}
function makeStdoutRouter() {
  const plugin = _polyfillGetImports('wasi:cli/stdout@0.2.6', { 'get-stdout': 'getStdout' });
  return makeCliStdoutRouter(plugin);
}
function makeStderrRouter() {
  const plugin = _polyfillGetImports('wasi:cli/stderr@0.2.6', { 'get-stderr': 'getStderr' });
  return makeCliStderrRouter(plugin);
}

// ── wasi:cli/terminal-{stdin,stdout,stderr} — get-terminal-{in,out,err} → option::none ──
//
// Routed through wasi-plugins via the bridge; encoders emit
// `val.none()` unconditionally (matches cognition's prior stub —
// Node + non-tty browser contexts don't advertise a terminal).
function makeTerminalNoneRouter(iface) {
  switch (iface) {
    case 'wasi:cli/terminal-stdin@0.2.6': {
      const plugin = _polyfillGetImports(iface, { 'get-terminal-stdin': 'getTerminalStdin' });
      return makeCliTerminalStdinRouter(plugin);
    }
    case 'wasi:cli/terminal-stdout@0.2.6': {
      const plugin = _polyfillGetImports(iface, { 'get-terminal-stdout': 'getTerminalStdout' });
      return makeCliTerminalStdoutRouter(plugin);
    }
    case 'wasi:cli/terminal-stderr@0.2.6': {
      const plugin = _polyfillGetImports(iface, { 'get-terminal-stderr': 'getTerminalStderr' });
      return makeCliTerminalStderrRouter(plugin);
    }
    default:
      throw new Error(`makeTerminalNoneRouter: unknown interface ${iface}`);
  }
}

// wasi:clocks/{monotonic,wall}-clock — see the wasi-plugins-backed
// factories near the top of this file.  Both delegate to
// @wasmos/wasi-plugins's clocks-plugin (performance.now() /
// Date.now() under the hood).

// ── wasi:filesystem/types — 9 methods on descriptor + directory-entry-stream ──
//
// Routed through wasi-plugins via the bridge.  Opencv's imgcodecs
// (via wasi-libc) declares these imports but never invokes them for
// in-memory decode/encode.  wasi-plugins provides real memfs impls;
// they return `no-entry` / `not-directory` etc. for paths that
// don't exist, which is functionally equivalent to opencv's prior
// blanket-`unsupported` stub for the compute-only workload's dead
// codepaths.

function makeFsTypesRouter() {
  const plugin = _polyfillGetImports('wasi:filesystem/types@0.2.6', {
    // Resource methods pass through under their WIT flat name
    // verbatim (per buildWasiImpls's runtime-guest emitter shape).
    '[method]descriptor.write-via-stream': '[method]descriptor.write-via-stream',
    '[method]descriptor.append-via-stream': '[method]descriptor.append-via-stream',
    '[method]descriptor.get-type': '[method]descriptor.get-type',
    '[method]descriptor.stat': '[method]descriptor.stat',
    '[method]descriptor.open-at': '[method]descriptor.open-at',
    '[method]descriptor.metadata-hash-at': '[method]descriptor.metadata-hash-at',
    // Freestanding func — safeIdent lowerCamels kebab-case.
    'filesystem-error-code': 'filesystemErrorCode',
    '[method]directory-entry-stream.read-directory-entry': '[method]directory-entry-stream.read-directory-entry',
    '[method]descriptor.read-via-stream': '[method]descriptor.read-via-stream',
  });
  return makeFilesystemTypesRouter(plugin);
}

// ── wasi:filesystem/preopens — get-directories ──

function makePreopensRouter() {
  // Routed through wasi-plugins.  Opencv doesn't configure any
  // preopens in the polyfill (createStandardPolyfill's default
  // filesystem config is empty), so `get-directories` returns
  // `[]` — same shape as cognition's prior stub.  A workload that
  // needed real preopens would seed them via
  // `createStandardPolyfill({ filesystem: { preopens: [...] } })`
  // in `ensureOpencvPolyfill`.
  const plugin = _polyfillGetImports('wasi:filesystem/preopens@0.2.6', {
    'get-directories': 'getDirectories',
  });
  return makeFilesystemPreopensRouter(plugin);
}
