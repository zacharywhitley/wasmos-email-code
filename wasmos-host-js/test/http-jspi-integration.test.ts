/**
 * Integration test — wit-js-bindgen generated bindings for
 * adapter-wasm-cm × JSPI transport.
 *
 * Companion to `http-jspi.test.ts` (unit tests for the JSPI transport
 * itself). This suite wires the *actual* toolchain we ship — our own
 * `wit-js-bindgen` (NOT jco) — against adapter-wasm-cm's WIT world
 * and reports whether the JSPI-transport surface plugs into the
 * generated bindings without further work.
 *
 * The bindings are pre-generated and committed under
 * `test/fixtures/adapter-wasm-cm-bindings/adapter.mjs` + `.d.ts`.
 * Regenerate with:
 *
 *   /path/to/wit-js-bindgen \
 *     /path/to/wasmos/crates/adapter-wasm-cm/wit \
 *     --world adapter --role consumer \
 *     --out test/fixtures/adapter-wasm-cm-bindings
 *
 * The wasm blob (`adapter_wasm_cm.component.wasm`) is a wasmos build
 * artifact; when it is not present the wasm-consuming block skips
 * cleanly (mirrors wasmos's `WASI_RS_TARGET` convention — env is set
 * only when the artifact was built for the test run).
 *
 * ## What this exercises vs. what it documents
 *
 * The test proves what *works* today and *documents* the two
 * currently-outstanding integration gaps between wit-js-bindgen's
 * emission and a JSPI end-to-end for adapter-wasm-cm's WIT surface:
 *
 *   1. **Interface-key namespacing.** wit-js-bindgen emits `imports`
 *      keyed by the *versioned* interface id (`wasmos:host/http@0.1.0`).
 *      wasmos-host-js's `makeHostJsImports` / `enableHttpForJspi`
 *      bundles use the *unversioned* jco convention
 *      (`wasmos:host/http`). Bridging is a one-line rename per
 *      interface — the test wires it explicitly so the mismatch is
 *      obvious rather than hidden inside a helper.
 *
 *   2. **JSPI wrapping of sync-declared imports.** The WIT declares
 *      `wasmos:host/http@0.1.0#fetch` as `func(req) -> result<...>`
 *      (no `async` keyword), so wit-js-bindgen emits a *synchronous*
 *      dispatcher — `(...) => { const _r = imports[..](..); _lower(..) }`.
 *      Plugging an async JSPI fetch there yields `_r = Promise`, and
 *      `_lower_anon155` throws when it tries to marshal a Promise as a
 *      Response record. To get JSPI to actually engage on this import
 *      wit-js-bindgen needs an equivalent of jco's
 *      `--async-imports 'wasmos:host/http@0.1.0#fetch'` — wrap the
 *      supplied async fn in `new WebAssembly.Suspending(...)` and
 *      route the wasm-side call through the resulting suspending
 *      function. See the "documented gap" test below for the specific
 *      code shape needed. Filed conceptually against wit-js-bindgen
 *      as "async-imports emission mode".
 *
 * Additionally, the component blob cannot be instantiated directly:
 * adapter-wasm-cm ships as a *component* (wasm version byte 0x0d),
 * and wit-js-bindgen's `instantiate()` calls `WebAssembly.instantiate`
 * which requires a *core* module (0x01). wasm-cm is the piece that
 * decodes the component and produces core-shaped instances the
 * bindings can drive. This split is by design — wit-js-bindgen owns
 * "emit JS glue"; wasm-cm owns "understand the CM binary" — but a
 * real end-to-end round trip needs both, and today wasm-cm's
 * JS-callable extraction is still in flight.
 */
import { describe, expect, test } from 'vitest'
import * as fs from 'node:fs'
import * as path from 'node:path'
import { fileURLToPath } from 'node:url'
import { enableHttpForJspi, makeJspiHttpFetch } from '../src/jspi.js'
import type { WasmosHostHttpRequest } from '../src/http-types.js'

const __dirname = path.dirname(fileURLToPath(import.meta.url))

const FIXTURE_BINDINGS = path.join(
  __dirname,
  'fixtures',
  'adapter-wasm-cm-bindings',
  'adapter.mjs',
)

// Mirrors wasmos's WASI_RS_TARGET skip pattern — the wasm artifact is
// a build output and the test must not turn red on a fresh clone.
const WASM_PATH =
  process.env.ADAPTER_WASM_CM_PATH ??
  path.resolve(
    __dirname,
    '..',
    '..',
    'wasmos',
    'target',
    'wasm32-unknown-unknown',
    'release',
    'adapter_wasm_cm.component.wasm',
  )

const wasmAvailable = fs.existsSync(WASM_PATH)

const jspiAvailable =
  typeof (WebAssembly as unknown as { Suspending?: unknown }).Suspending ===
    'function' &&
  typeof (WebAssembly as unknown as { promising?: unknown }).promising ===
    'function'

// -----------------------------------------------------------------------------
// Bindings-shape suite — always runs.
// -----------------------------------------------------------------------------

describe('wit-js-bindgen adapter bindings — loading', () => {
  test('generated bindings file exists (regenerate with wit-js-bindgen)', () => {
    expect(fs.existsSync(FIXTURE_BINDINGS)).toBe(true)
  })

  test('source declares an `export async function instantiate(module, imports)` entry point', async () => {
    const src = await fs.promises.readFile(FIXTURE_BINDINGS, 'utf-8')
    expect(src).toMatch(
      /export async function instantiate\(module,\s*imports\s*=\s*\{\}\)/,
    )
  })

  test('KNOWN wit-js-bindgen bug: duplicate handle-table `_ht_*` declarations when the same resource name appears in multiple imported interfaces', async () => {
    // adapter-wasm-cm imports both `wasmcm:host/component-runtime`
    // (resource `instance`) and `wasmcm:host/core-engine` (also resource
    // `instance`, plus resource `module` that collides with
    // `wasmos:runtime/core`'s `module`). wit-js-bindgen derives the
    // handle-table variable name from the resource name alone —
    // `_ht_instance`, `_ht_module` — so both collide and the generated
    // `.mjs` fails to parse ("Identifier '_ht_instance' has already
    // been declared").
    //
    // File an issue against wit-js-bindgen: namespace handle-table
    // variables by interface (`_ht_<pkg>_<iface>_<res>` or a per-
    // interface object). Until fixed, dynamic-import of these bindings
    // throws a SyntaxError before any wasm work can happen.
    const src = await fs.promises.readFile(FIXTURE_BINDINGS, 'utf-8')
    const htInstanceDecls =
      src.match(/^\s*const\s+_ht_instance\s*=\s*_makeHandleTable\(\)/gm) ?? []
    const htModuleDecls =
      src.match(/^\s*const\s+_ht_module\s*=\s*_makeHandleTable\(\)/gm) ?? []
    // The presence of >1 declaration is the bug; assert on that so
    // this test *starts passing on the pain we care about* and only
    // needs to be flipped once wit-js-bindgen namespaces its tables.
    // A green flip = the whole "dynamic import" story becomes
    // available and this test should be replaced by a real
    // `await import(FIXTURE_BINDINGS)` assertion.
    expect(
      htInstanceDecls.length + htModuleDecls.length,
    ).toBeGreaterThanOrEqual(2)
  })
})

// -----------------------------------------------------------------------------
// Imports-shape assertions — codifies what wit-js-bindgen expects on
// the caller's `imports` bag. Any change to that contract will fail
// here rather than silently at wasm-instantiation time.
// -----------------------------------------------------------------------------

describe('wit-js-bindgen adapter bindings — imports shape', () => {
  test('imports are keyed by versioned interface id', async () => {
    const src = await fs.promises.readFile(FIXTURE_BINDINGS, 'utf-8')
    // Every world-declared interface appears in the generated source
    // with an @version suffix. This is the load-bearing convention:
    // wit-js-bindgen looks up `imports["wasmos:host/http@0.1.0"]`, NOT
    // `imports["wasmos:host/http"]`. Any bridge from a jco-style
    // (unversioned) bundle must rewrite these keys.
    for (const key of [
      'wasmos:host/http@0.1.0',
      'wasmos:host/timers@0.1.0',
      'wasmos:host/http-streaming@0.1.0',
      'wasmos:runtime/core@0.2.0',
      'wasmcm:host/component-runtime@0.1.0',
      'wasmcm:host/core-engine@0.1.0',
    ]) {
      expect(src).toContain(`imports["${key}"]`)
    }
  })

  test('wasmos:host/http#fetch dispatcher is emitted synchronously', async () => {
    const src = await fs.promises.readFile(FIXTURE_BINDINGS, 'utf-8')
    // The generated dispatcher is `(...args) => { ... }` — NO leading
    // `async`, NO `new WebAssembly.Suspending(...)` wrap. This is
    // faithful to the WIT (which declares fetch as sync `func -> result`)
    // but it is *exactly* why an async JSPI fetch impl cannot be
    // plugged directly here — see "documented gap" below.
    expect(src).toMatch(
      /_wasmImports\["wasmos:host\/http@0\.1\.0"\]\["fetch"\]\s*=\s*\(\.\.\.args\)\s*=>/,
    )
    expect(src).not.toMatch(
      /_wasmImports\["wasmos:host\/http@0\.1\.0"\]\["fetch"\]\s*=\s*async/,
    )
    expect(src).not.toContain('new WebAssembly.Suspending')
  })

  test('wasmos:host/http-streaming#fetch dispatcher is emitted async', async () => {
    const src = await fs.promises.readFile(FIXTURE_BINDINGS, 'utf-8')
    // Streaming variant carries a `stream<u8>` param so wit-js-bindgen
    // marks the dispatcher async — this is the *only* place the
    // generator currently emits an async import dispatcher for our
    // world. Even so, no Suspending wrap is applied, so wasm cannot
    // consume the Promise return through a bare V8 without JSPI
    // machinery on the caller side.
    expect(src).toMatch(
      /_wasmImports\["wasmos:host\/http-streaming@0\.1\.0"\]\["fetch"\]\s*=\s*async/,
    )
  })
})

// -----------------------------------------------------------------------------
// JSPI transport ↔ wit-js-bindgen compat — verify enableHttpForJspi's
// shape and the shim required to feed it into wit-js-bindgen.
// -----------------------------------------------------------------------------

describe('enableHttpForJspi ↔ wit-js-bindgen shape bridge', () => {
  test('enableHttpForJspi bundle uses unversioned interface keys', () => {
    const bundle = enableHttpForJspi()
    // jco convention — every existing wasmos-host-js call site expects
    // this. wit-js-bindgen wants @version suffixes; the two bundles
    // are not swap-compatible without a rename.
    expect(bundle['wasmos:host/http']).toBeDefined()
    expect(bundle['wasmos:host/timers']).toBeDefined()
    expect(bundle['wasmos:host/http@0.1.0']).toBeUndefined()
    expect(bundle['wasmos:host/timers@0.1.0']).toBeUndefined()
  })

  test('one-line bridge remaps unversioned → versioned', () => {
    // The bridge every wit-js-bindgen consumer of wasmos-host-js will
    // want. Keep this pattern inline in tests until wit-js-bindgen
    // grows a `--unversioned-keys` flag, or wasmos-host-js grows a
    // `witJsBindgen: true` bundle mode.
    const versioned = {
      'wasmos:host/http@0.1.0': enableHttpForJspi()['wasmos:host/http'],
      'wasmos:host/timers@0.1.0': enableHttpForJspi()['wasmos:host/timers'],
    }
    expect(versioned['wasmos:host/http@0.1.0']).toBeDefined()
    const http = versioned['wasmos:host/http@0.1.0'] as { fetch: unknown }
    expect(typeof http.fetch).toBe('function')
  })
})

// -----------------------------------------------------------------------------
// The documented gap — plugging an async fetch into wit-js-bindgen's
// sync dispatcher fails. This test *proves* the failure mode so the
// fix (a `--async-imports` mode in wit-js-bindgen, or a WIT-level
// async annotation) has a regression to close against.
// -----------------------------------------------------------------------------

describe('async fetch × wit-js-bindgen sync dispatcher — documented gap', () => {
  test('the wit-js-bindgen dispatcher is sync — an async impl returns a Promise it cannot lower', async () => {
    // We can't hit this via a real wasm call without also standing up
    // wasm-cm's core-engine, but we can prove the dispatcher shape
    // synthetically. Simulate what wit-js-bindgen would do: fetch the
    // user impl, invoke it, then hand the result to a "lower"
    // function that expects a record — not a Promise.
    const bundle = enableHttpForJspi({
      fetch: (async () =>
        new Response(new Uint8Array([1]), { status: 200 })) as unknown as typeof fetch,
    })
    const asyncImpl = (bundle['wasmos:host/http'] as {
      fetch: (r: WasmosHostHttpRequest) => unknown
    }).fetch

    // The wit-js-bindgen dispatcher shape, reproduced faithfully.
    const dispatchLikeWitJsBindgen = (req: WasmosHostHttpRequest): unknown => {
      const _r = asyncImpl(req)
      // If we tried to marshal _r as a Response, we'd read `.status`
      // etc. off a Promise and get `undefined`. Show the shape.
      return _r
    }
    const result = dispatchLikeWitJsBindgen({
      method: 'GET',
      url: 'https://x/',
      headers: [],
      body: new Uint8Array(),
      timeoutNs: 0n,
    })
    expect(result).toBeInstanceOf(Promise)
    // Consume to avoid a dangling rejection warning.
    void (result as Promise<unknown>).catch(() => {})
  })

  test('the fix shape: wrap the async impl in WebAssembly.Suspending before feeding it to the bag', async () => {
    if (!jspiAvailable) {
      // On pre-JSPI Node, skip cleanly — we still document the shape.
      return
    }
    // The wit-js-bindgen enhancement (once landed) would emit
    // something like:
    //
    //   const _userFetch = imports[key][fname];
    //   const _susp = new WebAssembly.Suspending(async (...args) => {
    //       const req = { method: _readString(...), ... };
    //       const res = await _userFetch(req);
    //       return _lowerToI32OrPtr(res, retPtr);
    //   });
    //   _wasmImports[key][fname] = _susp;
    //
    // Then WebAssembly.instantiate binds `_susp` as the import; wasm
    // suspends at the call and V8 resumes it when the Promise settles.
    const Suspending = (
      WebAssembly as unknown as {
        Suspending: new (
          fn: (...args: unknown[]) => Promise<unknown>,
        ) => unknown
      }
    ).Suspending
    const impl = makeJspiHttpFetch({
      fetch: (async () =>
        new Response(new Uint8Array([9]), { status: 201 })) as unknown as typeof fetch,
    })
    // The bare async fn is what Suspending accepts — verify the shape.
    const suspending = new Suspending(async (): Promise<number> => {
      const resp = await impl({
        method: 'GET',
        url: 'https://x/',
        headers: [],
        body: new Uint8Array(),
        timeoutNs: 0n,
      })
      return resp.status
    })
    expect(suspending).toBeDefined()
    expect(typeof suspending).toBe('object')
  })
})

// -----------------------------------------------------------------------------
// wasm-instantiation attempt — skips if the artifact isn't present, or
// documents the component-not-core mismatch that wasm-cm must bridge.
// -----------------------------------------------------------------------------

const describeWasm = wasmAvailable ? describe : describe.skip

describeWasm('adapter-wasm-cm binary — direct-instantiation attempt', () => {
  test('the artifact is a component (version 0x0d), not a core module', async () => {
    const bytes = await fs.promises.readFile(WASM_PATH)
    // WebAssembly magic bytes then version-word first byte:
    //   00 61 73 6d 01 00 00 00  ← core module
    //   00 61 73 6d 0d 00 01 00  ← component (per component-model spec)
    expect(bytes[0]).toBe(0x00)
    expect(bytes[1]).toBe(0x61)
    expect(bytes[2]).toBe(0x73)
    expect(bytes[3]).toBe(0x6d)
    // Whichever byte order — 0x0d is the component marker byte.
    expect(bytes[4]).toBe(0x0d)
  })

  test('WebAssembly.compile refuses the component — expected, wasm-cm decodes it', async () => {
    const bytes = await fs.promises.readFile(WASM_PATH)
    let caught: unknown
    try {
      await WebAssembly.compile(bytes)
    } catch (e) {
      caught = e
    }
    expect(caught).toBeDefined()
    // Node/V8 reports "expected version 01 00 00 00, found 0d 00 01 00".
    expect(String((caught as Error).message)).toMatch(/version/i)
  })

  test('the imports bag wit-js-bindgen wants — assembled for the future wasm-cm-driven test', async () => {
    // Even without a runnable core module, we can build the imports
    // bag wit-js-bindgen expects and verify it satisfies the versioned-
    // key shape. When wasm-cm lands a JS-callable core-module
    // extractor for adapter-wasm-cm, this bag drops straight in.
    const versionedHttp = enableHttpForJspi({
      fetch: (async () =>
        new Response(new Uint8Array([1, 2, 3]), {
          status: 200,
          headers: { 'x-marker': 'yes' },
        })) as unknown as typeof fetch,
    })['wasmos:host/http']

    const importsForBindgen = {
      'wasmos:host/http@0.1.0': versionedHttp,
      // Stubs for the rest of the world's imports. Real drives supply
      // full impls; the shape is what matters here.
      'wasmos:host/timers@0.1.0': {
        'wait-for-nanos': () => ({ tag: 'ok' as const }),
        'wait-until-nanos': () => ({ tag: 'ok' as const }),
        'monotonic-now-nanos': () => 0n,
      },
      'wasmos:host/http-streaming@0.1.0': {
        fetch: async () => ({
          tag: 'err' as const,
          val: { category: 'unsupported' as const, message: 'not wired' },
        }),
      },
      // wasmcm:host/* would come from wasm-cm's own JS shim once
      // available; those interfaces expose resource classes (Component,
      // Instance, Runtime, Module, CoreInstance, Function, Memory,
      // Table, Global, GuestDispatch) plus the memory/global ops on
      // core-engine. Out of scope for this test — filed as the
      // "component→core-module bridge" gap.
    }
    expect(importsForBindgen['wasmos:host/http@0.1.0']).toBeDefined()
    expect(typeof (importsForBindgen['wasmos:host/http@0.1.0'] as {
      fetch: unknown
    }).fetch).toBe('function')
  })
})
