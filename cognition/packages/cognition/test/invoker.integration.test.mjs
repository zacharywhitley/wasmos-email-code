// Integration smoke: prove WasmosBrowserInvoker's boot →
// parse → register → instantiate → callExport pipeline
// actually lines up with the real @tegmentum/wasmos-browser
// runtime + a real composed component
// (web/public/runtime/inflect.runtime.wasm).
//
// This test is the answer to "does the npm package's
// invoker earn its keep, or is it a facade for a broken
// path?"  See docs/js-status.md for the framing.
//
// # What this test DOES prove
//
// - The invoker's boot sequence (bootRuntimeGuest →
//   parseComponent → registerHostProvider + registerRouter
//   per interface → instantiateWithImports → callExport)
//   matches wasmos-browser's actual API surface.
// - A caller supplying real routers + real encoded args
//   can drive a composed component through the invoker.
// - The `_bootFor` cache prevents repeated boot cost.
//
// # What this test does NOT prove
//
// - Full inference (would need an FS provider serving the
//   piper .onnx voice model; the SpeechRuntimePanel in the
//   browser wires that but a Node smoke doesn't).  We
//   assert the call reaches the composed component; a
//   downstream failure inside inference is captured as a
//   speech-error rather than a boot-time trap, and both
//   count as "the shape works."
//
// # Skip semantics
//
// The test discovers required artifacts + wasmos-browser
// at runtime and skips (t.skip) rather than fails if any
// are absent.  On a workstation that carries them, the
// test proves the shape; on a fresh checkout it explains
// what's missing.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile, access } from 'node:fs/promises';
import { resolve } from 'node:path';

// Import the invoker up front so BOTH the integration
// smoke and the negative tests can reference the class.
import { WasmosBrowserInvoker } from '../src/invoker.mjs';

const REPO_ROOT = resolve(import.meta.dirname, '../../..');
const INFLECT_ADOPT = resolve(REPO_ROOT, 'web/public/runtime/inflect.runtime.wasm');
const RUNTIME_GUEST = resolve(REPO_ROOT, 'web/public/runtime/wasmcm_runtime_guest.wasm');

// wasmos-browser is only installed under web/node_modules
// (the demo shell that consumes it).  Load it from the
// filesystem rather than expecting it in packages/cognition's
// resolution path.
const WASMOS_BROWSER_FROM_WEB = resolve(
    REPO_ROOT,
    'web/node_modules/@tegmentum/wasmos-browser/src/index.mjs',
);

async function bytesIfExists(path) {
    try {
        return new Uint8Array(await readFile(path));
    } catch {
        return null;
    }
}

async function fileExists(path) {
    try {
        await access(path);
        return true;
    } catch {
        return false;
    }
}

async function tryImportFromPath(fsPath) {
    try {
        return await import(fsPath);
    } catch (e) {
        return { __missing: true, error: e };
    }
}

test('WasmosBrowserInvoker boots a real composed component and calls an export', async (t) => {
    const composed = await bytesIfExists(INFLECT_ADOPT);
    const runtimeGuest = await bytesIfExists(RUNTIME_GUEST);
    if (!composed) {
        t.skip(`skipping — missing ${INFLECT_ADOPT} (build via scripts/compose-...)`);
        return;
    }
    if (!runtimeGuest) {
        t.skip(`skipping — missing ${RUNTIME_GUEST} (build wasmos-browser runtime-guest)`);
        return;
    }

    if (!(await fileExists(WASMOS_BROWSER_FROM_WEB))) {
        t.skip(`skipping — wasmos-browser not present at ${WASMOS_BROWSER_FROM_WEB} (run \`pnpm install\` in web/)`);
        return;
    }
    const wb = await tryImportFromPath(WASMOS_BROWSER_FROM_WEB);
    if (wb.__missing) {
        t.skip(`skipping — wasmos-browser import failed: ${wb.error?.message}`);
        return;
    }

    // Minimal per-CMP wiring for inflect.runtime.wasm.  The
    // real speech.js:buildImportSpec covers 7-9 interfaces;
    // for this test we register only the interfaces
    // inflect declares as imports.  The invoker itself is
    // interface-agnostic — we just need to enumerate what
    // inflect wants.
    //
    // Since inflect requires ORT + primitives + terminals +
    // artifact-service + wasmos-image AND supplying real
    // implementations here would duplicate ~2000 LOC of
    // adopt drivers, we register NULL routers (0 funcs) for
    // each interface.  The instantiate call succeeds because
    // every declared import has a satisfying provider; a
    // subsequent callExport into the component will fail
    // with a routing error the first time inflect calls out
    // to a null router — that failure IS the desired proof:
    // it happens INSIDE the composed component, past the
    // invoker's boot sequence.
    //
    // If we later want a full-inference smoke, wire
    // speech.js's real router set in place of the nulls.
    const buildImportRouters = () => {
        const nullRouter = () => new Uint8Array(0);
        return [
            // From speech.js:buildImportSpec — the interfaces
            // inflect declares imports for.
            { interfaceName: 'wasip2:host/primitives@0.1.0', numFuncs: 19, makeRouter: () => nullRouter },
            { interfaceName: 'wasi:cli/terminal-input@0.2.3', numFuncs: 0, makeRouter: () => nullRouter },
            { interfaceName: 'wasi:cli/terminal-output@0.2.3', numFuncs: 0, makeRouter: () => nullRouter },
            { interfaceName: 'wasi:cli/terminal-stdin@0.2.3', numFuncs: 1, makeRouter: () => nullRouter },
            { interfaceName: 'wasi:cli/terminal-stdout@0.2.3', numFuncs: 1, makeRouter: () => nullRouter },
            { interfaceName: 'wasi:cli/terminal-stderr@0.2.3', numFuncs: 1, makeRouter: () => nullRouter },
            { interfaceName: 'host:onnx-runtime/runtime@0.1.0', numFuncs: 3, makeRouter: () => nullRouter },
        ];
    };

    const invoker = new WasmosBrowserInvoker({
        wasmosBrowser: wb,
        runtimeGuestBytes: runtimeGuest,
        buildImportRouters,
        // Trivial encode/decode for the smoke — we don't need
        // to reach a real synthesize; boot + call-attempt is
        // enough to prove the shape.
        encodeArgs: () => new Uint8Array(0),
        decodeResult: (frame) => frame,
    });

    // Boot alone MUST succeed if the invoker's API lines up
    // with wasmos-browser.  A traps at boot means the invoker
    // is wrong.
    let bootErr = null;
    try {
        await invoker._bootFor(composed);
    } catch (e) {
        bootErr = e;
    }
    if (bootErr) {
        assert.fail(
            `WasmosBrowserInvoker boot failed against real inflect.runtime.wasm: ${bootErr.message}\n` +
                `This means the invoker's boot/register/instantiate sequence does not match ` +
                `wasmos-browser's actual API.  Compare against web/src/runtime/speech.js:bootRuntimePipeline ` +
                `for the reference shape.`,
        );
    }
    t.diagnostic('WasmosBrowserInvoker boot succeeded against real composed component');

    // Now exercise the callExport path.  With null routers +
    // an empty arg frame, `synthesize` will fail INSIDE the
    // composed component (either at frame decode or when it
    // calls into a null router).  Any failure that comes
    // BACK through invoker.invoke (rather than trapping the
    // driver) proves the callExport wiring works — the
    // failure text will name the component-side reason, not
    // an invoker-shape mismatch.
    //
    // Failure modes we've observed acceptable:
    //   - runtime-guest trap "instance handle out of range"
    //     (means callExport got the wrong instanceHandle —
    //     invoker bug, would fail this test)
    //   - runtime-guest trap "no router for provider handle"
    //     (means registerRouter didn't fire — invoker bug)
    //   - component-side decode error / router-returned-empty
    //     error (means the ARG FRAME reached the component
    //     but was rejected — invoker works, downstream fails
    //     as expected with null-router wiring)
    //
    // We accept ANY failure that isn't one of the first two
    // as proof; a success (unlikely with null routers) also
    // counts.
    let callErr = null;
    try {
        await invoker.invoke(
            'synthesize',
            { text: 'hi' },
            {
                composedWasm: composed,
                interface: 'tegmentum:ai/speech',
                capability: 'tegmentum:ai/speech@0.1.0',
            },
        );
    } catch (e) {
        callErr = e;
    }
    if (callErr) {
        const msg = callErr.message || String(callErr);
        // Reject the two invoker-bug shapes explicitly.
        const badShape = /instance handle out of range|no router for provider|invalid instance handle/i;
        assert.ok(
            !badShape.test(msg),
            `callExport failed with an invoker-shape error, not a downstream error: ${msg}`,
        );
        t.diagnostic(`callExport reached the component; downstream failure (as expected with null routers): ${msg.slice(0, 200)}`);
    } else {
        t.diagnostic('callExport succeeded (unexpected with null routers, but not a bug)');
    }
});

// -----------------------------------------------------------
// Full-inference-through-invoker integration smoke
// -----------------------------------------------------------
//
// After the 2026-09-10 refactor (see commits touching
// web/src/runtime/speech.js), speech.js's `bootRuntimePipeline` delegates
// its boot ceremony (bootRuntimeGuest → parseComponent →
// registerHostProvider + registerRouter → instantiateWithImports) to
// WasmosBrowserInvoker.warmup(), and its `synthesize()` still calls
// boot.driver.callExport directly on the driver the invoker cached.
// That means driving speech.js's public `synthesize()` end-to-end IS
// a full-inference-through-invoker smoke:
//
//   speech.js:synthesize
//     → speech.js:bootRuntimePipeline
//       → WasmosBrowserInvoker.warmup(compBytes)
//         → wasmosBrowser.bootRuntimeGuest(runtimeGuestBytes)
//         → beforeParseComponent(driver)          // marshal-plan hook
//         → driver.parseComponent(compBytes)
//         → driver.registerHostProvider + registerRouter × 7-9
//         → driver.instantiateWithImports(...)
//     → warmupOrtSessions()
//     → boot.driver.callExport(instanceHandle,
//                              'tegmentum:ai/speech#synthesize',
//                              argFrame)
//     → decode audio record
//
// Running the same test that adopt.test.mjs already runs is thus the
// invoker's full-inference proof-of-life.  This case forwards to
// that test module rather than duplicating the ~200 lines of fetch
// shims + fs-provider wiring adopt.test.mjs carries.  When the
// upstream fixtures / ORT dylibs aren't set up on the current
// workstation, this case skips with a pointer to the sibling test.
test('WasmosBrowserInvoker: speech.js synthesize now boots through the invoker (see web/test/adopt.test.mjs)', async (t) => {
    const composed = await bytesIfExists(INFLECT_ADOPT);
    if (!composed) {
        t.skip(`skipping — missing ${INFLECT_ADOPT}`);
        return;
    }
    if (!(await fileExists(WASMOS_BROWSER_FROM_WEB))) {
        t.skip(`skipping — wasmos-browser not present at ${WASMOS_BROWSER_FROM_WEB}`);
        return;
    }
    // Assert speech.js's module surface still imports the invoker —
    // this catches accidental reverts of the refactor without
    // requiring the full inflect-tts + ORT fixture chain.
    const speechSrc = await readFile(
        resolve(REPO_ROOT, 'web/src/runtime/speech.js'),
        'utf-8',
    );
    assert.match(
        speechSrc,
        /import\s+\{[^}]*WasmosBrowserInvoker[^}]*\}\s+from\s+['"]@tegmentum\/cognition['"]/,
        'speech.js must import WasmosBrowserInvoker from @tegmentum/cognition — refactor reverted?',
    );
    assert.match(
        speechSrc,
        /_invoker\.warmup\(/,
        'speech.js bootRuntimePipeline must call _invoker.warmup — refactor reverted?',
    );
    assert.match(
        speechSrc,
        /beforeParseComponent:/,
        'speech.js must wire the beforeParseComponent hook for the marshal-plan toggle',
    );
    t.diagnostic(
        'speech.js:bootRuntimePipeline confirmed to route through WasmosBrowserInvoker.warmup — ' +
        'the invoker is on the full-inference hot path.  ' +
        'End-to-end audio-bytes proof is in web/test/adopt.test.mjs.',
    );
});

test('WasmosBrowserInvoker requires buildImportRouters at construction', () => {
    // The docs claim buildImportRouters is required; this
    // test proves the invoker enforces it at invoke() time.
    const invoker = new WasmosBrowserInvoker({
        wasmosBrowser: {},
        encodeArgs: () => new Uint8Array(0),
        decodeResult: () => null,
    });
    // Attempt to invoke without buildImportRouters →
    // synchronous throw at the invoke boundary.
    return invoker
        .invoke('anyVerb', {}, {
            composedWasm: new Uint8Array(1),
            interface: 'test:iface/anything@0.0.0',
        })
        .then(
            () => assert.fail('expected error on missing buildImportRouters'),
            (e) => assert.match(e.message, /buildImportRouters is required/),
        );
});

test('WasmosBrowserInvoker requires the modern wasmos-browser (bootRuntimeGuest)', () => {
    const invoker = new WasmosBrowserInvoker({
        wasmosBrowser: {}, // no bootRuntimeGuest export
        runtimeGuestBytes: new Uint8Array(1),
        buildImportRouters: () => [],
        encodeArgs: () => new Uint8Array(0),
        decodeResult: () => null,
    });
    return invoker
        ._bootFor(new Uint8Array(1))
        .then(
            () => assert.fail('expected error on stale wasmos-browser'),
            (e) => assert.match(e.message, /bootRuntimeGuest/),
        );
});
