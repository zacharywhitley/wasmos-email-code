import { test } from 'node:test';
import assert from 'node:assert/strict';

import { MockInvoker, WasmosBrowserInvoker, JcoInvoker } from '../src/invoker.mjs';

// ── MockInvoker ────────────────────────────────────────────

test('MockInvoker returns canned response for known verb', async () => {
    const inv = new MockInvoker({ synthesize: { audio: [0.1, 0.2], sampleRate: 22050 } });
    const result = await inv.invoke('synthesize', { text: 'hi' }, {});
    assert.deepEqual(result, { audio: [0.1, 0.2], sampleRate: 22050 });
});

test('MockInvoker supports function-valued responses', async () => {
    const inv = new MockInvoker({
        transcribe: (params) => ({ text: `transcribed:${params.audio.length}bytes` }),
    });
    const result = await inv.invoke(
        'transcribe',
        { audio: new Uint8Array(1024) },
        {},
    );
    assert.equal(result.text, 'transcribed:1024bytes');
});

test('MockInvoker rejects unknown verb', async () => {
    const inv = new MockInvoker({ generate: 'stub' });
    await assert.rejects(
        () => inv.invoke('synthesize', {}, {}),
        /no canned response for verb "synthesize"/,
    );
});

test('MockInvoker captures invocation history', async () => {
    const inv = new MockInvoker({ embed: [0.1, 0.2] });
    await inv.invoke('embed', { text: 'a' }, { interface: 'tegmentum:ai/embed' });
    await inv.invoke('embed', { text: 'b' }, { interface: 'tegmentum:ai/embed' });
    assert.equal(inv.calls.length, 2);
    assert.equal(inv.calls[0].verb, 'embed');
    assert.equal(inv.calls[1].params.text, 'b');
    assert.equal(inv.calls[0].ctx.interface, 'tegmentum:ai/embed');
});

// ── WasmosBrowserInvoker construction ──────────────────────

test('WasmosBrowserInvoker requires wasmosBrowser option', () => {
    assert.throws(
        () => new WasmosBrowserInvoker({}),
        /wasmosBrowser required/,
    );
});

test('WasmosBrowserInvoker rejects invoke without interface in ctx', async () => {
    const inv = new WasmosBrowserInvoker({
        wasmosBrowser: { bootComponentGuest: async () => ({}) },
        encodeArgs: () => new Uint8Array(),
        decodeResult: () => ({}),
    });
    await assert.rejects(
        () => inv.invoke('synthesize', {}, { composedWasm: new Uint8Array() }),
        /ctx\.interface required/,
    );
});

test('WasmosBrowserInvoker rejects invoke without composedWasm', async () => {
    const inv = new WasmosBrowserInvoker({
        wasmosBrowser: { bootComponentGuest: async () => ({}) },
        encodeArgs: () => new Uint8Array(),
        decodeResult: () => ({}),
    });
    await assert.rejects(
        () => inv.invoke('synthesize', {}, { interface: 'tegmentum:ai/speech' }),
        /composedWasm required/,
    );
});

test('WasmosBrowserInvoker rejects invoke when encoders not configured', async () => {
    const inv = new WasmosBrowserInvoker({
        wasmosBrowser: { bootRuntimeGuest: async () => ({ driver: {} }) },
        // encodeArgs + decodeResult intentionally omitted
    });
    await assert.rejects(
        () => inv.invoke('synthesize', {}, {
            composedWasm: new Uint8Array(),
            interface: 'tegmentum:ai/speech',
        }),
        /encodeArgs \+ decodeResult are required/,
    );
});

test('WasmosBrowserInvoker end-to-end with fake wasmosBrowser matching real API', async () => {
    // Prove the boot + register + instantiate + encode + call
    // + decode chain works against a fake wasmos-browser that
    // mirrors the REAL API surface (see
    // wasmcm-runtime-guest-loader.d.mts):
    //   bootRuntimeGuest → { driver }
    //   driver.parseComponent(bytes) → componentHandle
    //   driver.registerHostProvider(iface, numFuncs) → providerHandle
    //   driver.registerRouter(providerHandle, routerFn)
    //   driver.instantiateWithImports(componentHandle, imports)
    //     → instanceHandle
    //   driver.callExport(instanceHandle, verb, argFrame)
    //     → resultFrame
    const seen = { registered: [], calls: [], imports: null };
    let nextHandle = 100;
    const fakeDriver = {
        parseComponent(_bytes) {
            return 0xC0; // synthetic componentHandle
        },
        registerHostProvider(interfaceName, numFuncs) {
            const h = nextHandle++;
            seen.registered.push({ interfaceName, numFuncs, providerHandle: h });
            return h;
        },
        registerRouter(providerHandle, router) {
            const entry = seen.registered.find((e) => e.providerHandle === providerHandle);
            if (entry) entry.router = router;
        },
        async instantiateWithImports(componentHandle, imports) {
            seen.imports = { componentHandle, imports };
            return 0xE1; // synthetic instanceHandle
        },
        async callExport(instanceHandle, exportName, argFrame) {
            seen.calls.push({ instanceHandle, exportName, argFrameLen: argFrame.length });
            // Return the arg frame back with a 2-byte prefix so
            // the test can assert the encode → call → decode chain.
            return new Uint8Array([0xC0, 0xDE, ...argFrame]);
        },
    };
    const fakeWasmosBrowser = {
        async bootRuntimeGuest(_bytes, _opts) {
            return { driver: fakeDriver, module: null };
        },
    };
    const inv = new WasmosBrowserInvoker({
        wasmosBrowser: fakeWasmosBrowser,
        runtimeGuestBytes: new Uint8Array([0x00, 0x61, 0x73, 0x6D]),
        buildImportRouters() {
            return [
                {
                    interfaceName: 'wasip2:host/primitives@0.1.0',
                    numFuncs: 19,
                    makeRouter: () => () => new Uint8Array(0),
                },
            ];
        },
        encodeArgs(params) {
            return new TextEncoder().encode(JSON.stringify(params));
        },
        decodeResult(frame) {
            // Strip the 2-byte prefix the fake driver injected.
            return {
                preamble: [frame[0], frame[1]],
                echo: JSON.parse(new TextDecoder().decode(frame.slice(2))),
            };
        },
    });

    const result = await inv.invoke(
        'synthesize',
        { text: 'hi' },
        {
            composedWasm: new Uint8Array([0x00, 0x61, 0x73, 0x6D, 0x0d, 0x00]),
            interface: 'tegmentum:ai/speech',
            capability: 'tegmentum:ai/speech@0.1.0',
        },
    );

    // Host provider was registered under the declared interface name.
    assert.equal(seen.registered.length, 1);
    assert.equal(seen.registered[0].interfaceName, 'wasip2:host/primitives@0.1.0');
    assert.equal(seen.registered[0].numFuncs, 19);
    // Router was registered against the provider handle.
    assert.ok(typeof seen.registered[0].router === 'function');
    // Instantiate saw the imports list.
    assert.equal(seen.imports.componentHandle, 0xC0);
    assert.equal(seen.imports.imports.length, 1);
    assert.equal(seen.imports.imports[0].interfaceName, 'wasip2:host/primitives@0.1.0');
    // Call went to the instance handle + fully-qualified export name.
    assert.equal(seen.calls.length, 1);
    assert.equal(seen.calls[0].instanceHandle, 0xE1);
    assert.equal(seen.calls[0].exportName, 'tegmentum:ai/speech#synthesize');
    // Round-trip preserved the request.
    assert.deepEqual(result.preamble, [0xC0, 0xDE]);
    assert.deepEqual(result.echo, { text: 'hi' });
});

test('WasmosBrowserInvoker caches boot per composed wasm buffer', async () => {
    let bootCount = 0;
    const fakeDriver = {
        parseComponent() { return 1; },
        registerHostProvider() { return 1; },
        registerRouter() {},
        async instantiateWithImports() { return 1; },
        async callExport() { return new Uint8Array(); },
    };
    const inv = new WasmosBrowserInvoker({
        wasmosBrowser: {
            async bootRuntimeGuest() {
                bootCount += 1;
                return { driver: fakeDriver };
            },
        },
        runtimeGuestBytes: new Uint8Array(),
        buildImportRouters: () => [],
        encodeArgs: () => new Uint8Array(),
        decodeResult: () => null,
    });
    const wasm = new Uint8Array([0x00, 0x61, 0x73, 0x6D]);
    const ctx = { composedWasm: wasm, interface: 'tegmentum:ai/speech' };
    await inv.invoke('synthesize', {}, ctx);
    await inv.invoke('synthesize', {}, ctx);
    assert.equal(bootCount, 1);
});

test('WasmosBrowserInvoker.warmup builds + caches boot without an invoke', async () => {
    let bootCount = 0;
    let instantiateCount = 0;
    const fakeDriver = {
        parseComponent() { return 42; },
        registerHostProvider() { return 7; },
        registerRouter() {},
        async instantiateWithImports() { instantiateCount += 1; return 0xE1; },
        async callExport() { throw new Error('warmup must not callExport'); },
    };
    const inv = new WasmosBrowserInvoker({
        wasmosBrowser: {
            async bootRuntimeGuest() {
                bootCount += 1;
                return { driver: fakeDriver, module: null };
            },
        },
        runtimeGuestBytes: new Uint8Array(),
        buildImportRouters: () => [],
        encodeArgs: (f) => f,
        decodeResult: (f) => f,
    });
    const wasm = new Uint8Array([0x00, 0x61, 0x73, 0x6D]);
    const boot1 = await inv.warmup(wasm);
    const boot2 = await inv.warmup(wasm);
    assert.equal(boot1.instanceHandle, 0xE1);
    assert.equal(boot1.componentHandle, 42);
    assert.equal(bootCount, 1);
    assert.equal(instantiateCount, 1);
    assert.strictEqual(boot1, boot2);
});

test('WasmosBrowserInvoker beforeParseComponent hook fires between boot + parseComponent', async () => {
    const trace = [];
    const fakeDriver = {
        ex: {
            wasmcm_set_marshal_plan_enabled(v) { trace.push({ set_plan: v }); },
        },
        parseComponent() { trace.push('parseComponent'); return 1; },
        registerHostProvider() { return 1; },
        registerRouter() {},
        async instantiateWithImports() { trace.push('instantiateWithImports'); return 1; },
    };
    const inv = new WasmosBrowserInvoker({
        wasmosBrowser: {
            async bootRuntimeGuest() {
                trace.push('bootRuntimeGuest');
                return { driver: fakeDriver, module: null };
            },
        },
        runtimeGuestBytes: new Uint8Array(),
        buildImportRouters: () => [],
        encodeArgs: (f) => f,
        decodeResult: (f) => f,
        beforeParseComponent: async (driver) => {
            trace.push('beforeParseComponent');
            driver.ex.wasmcm_set_marshal_plan_enabled(0);
        },
    });
    await inv.warmup(new Uint8Array([0x00, 0x61, 0x73, 0x6D]));
    assert.deepEqual(trace, [
        'bootRuntimeGuest',
        'beforeParseComponent',
        { set_plan: 0 },
        'parseComponent',
        'instantiateWithImports',
    ]);
});

test('WasmosBrowserInvoker beforeParseComponent fires once per fresh boot (cache-safe)', async () => {
    let count = 0;
    const fakeDriver = {
        parseComponent() { return 1; },
        registerHostProvider() { return 1; },
        registerRouter() {},
        async instantiateWithImports() { return 1; },
    };
    const inv = new WasmosBrowserInvoker({
        wasmosBrowser: {
            async bootRuntimeGuest() { return { driver: fakeDriver, module: null }; },
        },
        runtimeGuestBytes: new Uint8Array(),
        buildImportRouters: () => [],
        encodeArgs: (f) => f,
        decodeResult: (f) => f,
        beforeParseComponent: () => { count += 1; },
    });
    const wasm = new Uint8Array([0x00, 0x61, 0x73, 0x6D]);
    await inv.warmup(wasm);
    await inv.warmup(wasm);
    assert.equal(count, 1);
});

test('WasmosBrowserInvoker.warmup rejects missing composedWasm', async () => {
    const inv = new WasmosBrowserInvoker({
        wasmosBrowser: { bootRuntimeGuest: async () => ({ driver: {} }) },
        runtimeGuestBytes: new Uint8Array(),
        buildImportRouters: () => [],
        encodeArgs: (f) => f,
        decodeResult: (f) => f,
    });
    await assert.rejects(() => inv.warmup(null), /composedWasm required/);
    await assert.rejects(() => inv.warmup(undefined), /composedWasm required/);
});

test('WasmosBrowserInvoker forwards bootOptions to bootRuntimeGuest', async () => {
    let observed = null;
    const inv = new WasmosBrowserInvoker({
        wasmosBrowser: {
            async bootRuntimeGuest(_bytes, opts) {
                observed = opts;
                return { driver: {
                    parseComponent() { return 1; },
                    registerHostProvider() { return 1; },
                    registerRouter() {},
                    async instantiateWithImports() { return 1; },
                }, module: null };
            },
        },
        runtimeGuestBytes: new Uint8Array(),
        buildImportRouters: () => [],
        encodeArgs: (f) => f,
        decodeResult: (f) => f,
        bootOptions: { jspi: true },
    });
    await inv.warmup(new Uint8Array([0x00, 0x61, 0x73, 0x6D]));
    assert.deepEqual(observed, { jspi: true });
});

test('WasmosBrowserInvoker defaults bootOptions to { jspi: auto }', async () => {
    let observed = null;
    const inv = new WasmosBrowserInvoker({
        wasmosBrowser: {
            async bootRuntimeGuest(_bytes, opts) {
                observed = opts;
                return { driver: {
                    parseComponent() { return 1; },
                    registerHostProvider() { return 1; },
                    registerRouter() {},
                    async instantiateWithImports() { return 1; },
                }, module: null };
            },
        },
        runtimeGuestBytes: new Uint8Array(),
        buildImportRouters: () => [],
        encodeArgs: (f) => f,
        decodeResult: (f) => f,
    });
    await inv.warmup(new Uint8Array([0x00, 0x61, 0x73, 0x6D]));
    assert.deepEqual(observed, { jspi: 'auto' });
});

test('WasmosBrowserInvoker throws when wasmos-browser lacks bootRuntimeGuest', async () => {
    const inv = new WasmosBrowserInvoker({
        wasmosBrowser: { placeholder: true },
        runtimeGuestBytes: new Uint8Array(),
        buildImportRouters: () => [],
        encodeArgs: () => new Uint8Array(),
        decodeResult: () => null,
    });
    await assert.rejects(
        () => inv.invoke('synthesize', {}, {
            composedWasm: new Uint8Array(),
            interface: 'tegmentum:ai/speech',
        }),
        /bootRuntimeGuest/,
    );
});

test('WasmosBrowserInvoker requires buildImportRouters', async () => {
    const inv = new WasmosBrowserInvoker({
        wasmosBrowser: { bootRuntimeGuest: async () => ({ driver: {} }) },
        runtimeGuestBytes: new Uint8Array(),
        encodeArgs: () => new Uint8Array(),
        decodeResult: () => null,
    });
    await assert.rejects(
        () => inv.invoke('synthesize', {}, {
            composedWasm: new Uint8Array(),
            interface: 'tegmentum:ai/speech',
        }),
        /buildImportRouters is required/,
    );
});

// ── JcoInvoker ────────────────────────────────────────────

test('JcoInvoker requires transpiled option', () => {
    assert.throws(
        () => new JcoInvoker({}),
        /options\.transpiled required/,
    );
});

test('JcoInvoker rejects invoke without interface in ctx', async () => {
    const inv = new JcoInvoker({ transpiled: {} });
    await assert.rejects(
        () => inv.invoke('generate', {}, {}),
        /ctx\.interface required/,
    );
});

test('JcoInvoker looks up namespaced export by interface path', async () => {
    // Simulate a jco-transpiled module for tegmentum:ai/speech:
    //   module.tegmentum.ai.speech.synthesize(params)
    let seenParams = null;
    const fakeTranspiled = {
        tegmentum: {
            ai: {
                speech: {
                    synthesize(params) {
                        seenParams = params;
                        return { sampleRate: 22050, channels: 1, samples: [] };
                    },
                },
            },
        },
    };
    const inv = new JcoInvoker({ transpiled: fakeTranspiled });
    const result = await inv.invoke(
        'synthesize',
        { text: 'hi' },
        { interface: 'tegmentum:ai/speech' },
    );
    assert.equal(result.sampleRate, 22050);
    assert.deepEqual(seenParams, { text: 'hi' });
});

test('JcoInvoker converts kebab-case interface + verb to camelCase lookups', async () => {
    // text-generation → textGeneration namespace; multi-word
    // verb stays camelCase on the jco side too.
    let called = false;
    const inv = new JcoInvoker({
        transpiled: {
            tegmentum: {
                ai: {
                    textGeneration: {
                        generate(params) {
                            called = true;
                            return [{ token: params.prompt }];
                        },
                    },
                },
            },
        },
    });
    const result = await inv.invoke(
        'generate',
        { prompt: 'once upon' },
        { interface: 'tegmentum:ai/text-generation' },
    );
    assert.ok(called);
    assert.equal(result[0].token, 'once upon');
});

test('JcoInvoker throws when transpiled module has no matching export', async () => {
    const inv = new JcoInvoker({
        transpiled: { tegmentum: { ai: { speech: { /* no synthesize */ } } } },
    });
    await assert.rejects(
        () => inv.invoke('synthesize', {}, { interface: 'tegmentum:ai/speech' }),
        /no export for "tegmentum:ai\/speech"\.synthesize/,
    );
});
