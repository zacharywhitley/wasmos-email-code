// Invoker seam — the interface Pipeline uses to call into
// a running composed wasm.
//
// The Invoker interface is deliberately narrow:
//
//     interface Invoker {
//         invoke(verb, params, {composedWasm, resolver, interface}) -> Promise<any>;
//     }
//
// `verb` is the WIT interface function name (e.g. "synthesize",
// "transcribe", "generate", "embed"); `params` is the record
// the WIT function expects (produced by the task adapter's
// prepareInput); `composedWasm` is the Uint8Array from the
// CMP archive; `resolver` is the ArtifactResolver for
// xet-scheme artifacts the wasm may need at load time.
// `interface` is the WIT interface's fully-qualified name
// (e.g. "tegmentum:ai/speech") — Pipeline injects it from
// the task adapter's `capability` field so the invoker can
// look up the right export.
//
// Each concrete Invoker is responsible for:
//   1. Compiling the wasm (per-load caching is the impl's
//      choice)
//   2. Providing host imports (host:onnx-runtime,
//      host:llama-runtime, tegmentum:ai/cancel-signal,
//      wasi:*)
//   3. Materializing xet-scheme artifact bytes to whatever
//      surface the wasm reads (WASI preopen, in-memory
//      host:artifact-service, etc.)
//   4. Calling the WIT verb + returning its result

/**
 * Abstract Invoker interface. Not literally required (JS
 * duck-types) but documents the shape.
 *
 * @typedef {object} InvokerContext
 * @property {Uint8Array} composedWasm
 * @property {object} [resolver] - ArtifactResolver for xet-scheme lookups
 * @property {string} [interface] - Fully-qualified WIT interface name (e.g. "tegmentum:ai/speech")
 * @property {string} [capability] - Full capability TRI (e.g. "tegmentum:ai/speech@0.1.0")
 *
 * @typedef {object} Invoker
 * @property {(verb: string, params: any, ctx: InvokerContext) => Promise<any>} invoke
 */

// -----------------------------------------------------------
// wasmos-browser bridge
// -----------------------------------------------------------

/**
 * Invoker backed by @tegmentum/wasmos-browser (the adopt-mode
 * runtime already live in web/).
 *
 * # Construction
 *
 * ```js
 * import * as wasmosBrowser from '@tegmentum/wasmos-browser';
 * import runtimeGuestUrl from '@tegmentum/wasmos-browser/runtime-guest.wasm?url';
 *
 * const invoker = new WasmosBrowserInvoker({
 *     wasmosBrowser,
 *     runtimeGuestUrl,
 *     buildImportRouters(driver, ctx) {
 *         // Returns an iterable of { handle, router } to register
 *         // via driver.registerRouter. Handles come from the
 *         // driver's instantiateWithImports return value.
 *         return [
 *             { handle: ctx.handles.primitives, router: makePrimitivesRouter(ctx.fs) },
 *             { handle: ctx.handles.onnxRuntime, router: makeOnnxRuntimeRouter() },
 *         ];
 *     },
 *     encodeArgs(params) { return encodeFrame(paramsToVals(params)); },
 *     decodeResult(frame) { return decodeFrame(frame); },
 * });
 * ```
 *
 * # Per-CMP wiring
 *
 * The `buildImportRouters` callback is where per-CMP host wiring
 * lives — a piper CMP needs host:onnx-runtime + wasip2:host/
 * primitives + wasi:cli/*; an LLM CMP needs host:llama-runtime;
 * a whisper CMP needs host:onnx-runtime + wasip2:host/primitives.
 * See `web/src/runtime/speech.js` for a full worked example (~2200
 * lines wiring the piper composed wasm end-to-end).
 *
 * A caller who wants a canned "pick the right routers based on
 * capability TRI" facade builds that on top — this class stays
 * capability-agnostic so a CMP with an unusual host mix (custom
 * ffmpeg-encoder, WebGPU-adopting inference) plugs in without a
 * framework change.
 */
export class WasmosBrowserInvoker {
    /**
     * @param {object} options
     * @param {object} options.wasmosBrowser - the @tegmentum/wasmos-browser module
     * @param {string} [options.runtimeGuestUrl] - URL of runtime-guest.wasm (bundler emit)
     * @param {Uint8Array} [options.runtimeGuestBytes] - preloaded runtime-guest bytes (alt to URL)
     * @param {(driver: any, ctx: object) => Iterable<{handle: number, router: Function}>} [options.buildImportRouters]
     *     Per-CMP router wiring — see class docstring.
     * @param {(params: any, ctx: object) => Uint8Array} [options.encodeArgs]
     *     Encode task-adapter WIT params → arg frame the guest expects.
     *     Default uses `web/src/runtime/codec.js`-shape encoder if a
     *     `wasmosBrowser.encodeFrame` re-export is available; otherwise
     *     throws on the first invocation with a message pointing at
     *     web/src/adopt for the pattern.
     * @param {(frame: Uint8Array, ctx: object) => any} [options.decodeResult]
     *     Decode result frame → JS value the shapeOutput adapter reads.
     * @param {object} [options.bootOptions]
     *     Options forwarded verbatim to
     *     `wasmosBrowser.bootRuntimeGuest(bytes, options)`.  Defaults
     *     to `{ jspi: 'auto' }` (matches the wasmos-browser
     *     recommendation for adopt-mode workloads).  Pass
     *     `{ jspi: true }` when a workload requires JSPI as a hard
     *     prerequisite — the opencv-adopt pipeline is the current
     *     example (`web/src/runtime/opencv.js`).
     * @param {(driver: any) => (void | Promise<void>)} [options.beforeParseComponent]
     *     Optional hook called after `bootRuntimeGuest` returns a
     *     ready driver but before `parseComponent`.  Rare escape
     *     hatch for callers that need to poke a `driver.ex.*`
     *     extern before the component is parsed — see the
     *     marshal-plan A/B toggle in
     *     web/src/runtime/speech.js::bootRuntimePipeline for the
     *     canonical use case (INFLECT_MARSHAL_PLAN_DISABLED=1).
     *     Fires once per fresh boot (i.e. once per composedWasm
     *     the invoker's WeakMap has not seen yet).
     */
    constructor(options = {}) {
        if (!options.wasmosBrowser) {
            throw new Error(
                'WasmosBrowserInvoker: options.wasmosBrowser required (import * as wasmosBrowser from @tegmentum/wasmos-browser)',
            );
        }
        this._wasmosBrowser = options.wasmosBrowser;
        this._runtimeGuestUrl = options.runtimeGuestUrl ?? null;
        this._runtimeGuestBytes = options.runtimeGuestBytes ?? null;
        this._buildImportRouters = options.buildImportRouters ?? null;
        this._encodeArgs = options.encodeArgs ?? null;
        this._decodeResult = options.decodeResult ?? null;
        this._beforeParseComponent = options.beforeParseComponent ?? null;
        this._bootOptions = options.bootOptions ?? { jspi: 'auto' };
        // Cached boot — reused across invocations for the same
        // composed wasm bytes.
        this._bootCache = new WeakMap();
    }

    /**
     * Pre-build (and cache) the boot for `composedWasm` without
     * invoking any WIT verb.  Useful for callers that want to
     * measure boot cost separately from invoke cost, or that want
     * to hold onto the raw driver/instance handles (see
     * `web/src/runtime/embed-common.js`'s bootDiagnostic).  Safe to
     * call multiple times — subsequent calls hit the cache.
     *
     * @param {Uint8Array} composedWasm
     * @returns {Promise<{ driver: any, module: any, componentHandle: number, instanceHandle: number }>}
     */
    async warmup(composedWasm) {
        if (!composedWasm) {
            throw new Error('WasmosBrowserInvoker.warmup: composedWasm required');
        }
        return await this._bootFor(composedWasm);
    }

    /**
     * @param {string} verb
     * @param {any} params
     * @param {InvokerContext} ctx
     */
    async invoke(verb, params, ctx) {
        const iface = ctx.interface;
        if (!iface) {
            throw new Error(
                'WasmosBrowserInvoker: ctx.interface required — Pipeline injects it from the task adapter',
            );
        }
        if (!ctx.composedWasm) {
            throw new Error('WasmosBrowserInvoker: ctx.composedWasm required');
        }
        if (!this._encodeArgs || !this._decodeResult) {
            throw new Error(
                'WasmosBrowserInvoker: encodeArgs + decodeResult are required at construction — ' +
                    'see web/src/runtime/codec.js for the arg/result frame encoding the wasmos-browser ' +
                    'runtime-guest expects.',
            );
        }
        if (!this._buildImportRouters) {
            throw new Error(
                'WasmosBrowserInvoker: buildImportRouters is required at construction. Every CMP ' +
                    'must declare which WIT interfaces its component imports + supply a router for each ' +
                    '(shape: [{ interfaceName, numFuncs, makeRouter }]). See web/src/runtime/speech.js:' +
                    'buildImportSpec for a real per-CMP wiring example.',
            );
        }

        const boot = await this._bootFor(ctx.composedWasm);

        // `callExport` takes the interface#verb key in canonical
        // form.  Real wasmos-browser signature is 3-arg:
        // (instanceHandle, name, argFrame).
        const argFrame = this._encodeArgs(params, ctx);
        const resultFrame = await boot.driver.callExport(
            boot.instanceHandle,
            `${iface}#${verb}`,
            argFrame,
        );
        return this._decodeResult(resultFrame, ctx);
    }

    async _bootFor(composedWasm) {
        const cached = this._bootCache.get(composedWasm);
        if (cached) return cached;

        const wb = this._wasmosBrowser;
        const runtimeGuestBytes = await this._loadRuntimeGuest();

        // Real wasmos-browser boot sequence:
        //   1. bootRuntimeGuest(runtimeGuestBytes, { jspi: 'auto' })
        //      → { driver }
        //   2. driver.parseComponent(componentBytes) → componentHandle
        //   3. For each imported interface the component declares:
        //      registerHostProvider(interfaceName, numFuncs)
        //      → providerHandle
        //      registerRouter(providerHandle, routerFn)
        //   4. driver.instantiateWithImports(componentHandle,
        //      [{ interfaceName, providerHandle }, ...])
        //      → instanceHandle
        //   5. driver.callExport(instanceHandle, verb, argFrame)
        //
        // Both bootRuntimeGuest / bootComponentGuest are provided by
        // recent wasmos-browser; the fallback path handles the older
        // split-shape API where instantiate signature is
        // (componentHandle, imports).
        if (typeof wb.bootRuntimeGuest !== 'function') {
            throw new Error(
                'WasmosBrowserInvoker: wasmosBrowser does not export bootRuntimeGuest — ' +
                    'the pinned wasmos-browser version is too old.  Bump to a build that ' +
                    'exports { bootRuntimeGuest }.',
            );
        }
        const rg = await wb.bootRuntimeGuest(runtimeGuestBytes, this._bootOptions);
        // Optional escape-hatch hook — see the `beforeParseComponent`
        // JSDoc on the constructor for context.  Fires exactly once
        // per fresh boot, between runtime-guest ready and
        // parseComponent.
        if (this._beforeParseComponent) {
            await this._beforeParseComponent(rg.driver);
        }
        const componentHandle = rg.driver.parseComponent(composedWasm);

        // Register host providers per CMP-supplied spec.
        // buildImportRouters returns [{ interfaceName, numFuncs, makeRouter }]
        // — one entry per imported WIT interface.
        const importSpecs = this._buildImportRouters(rg.driver, {
            composedWasm,
        });
        const imports = [];
        for (const spec of importSpecs) {
            if (!spec || typeof spec.interfaceName !== 'string') {
                throw new Error(
                    'WasmosBrowserInvoker: buildImportRouters must return entries of shape ' +
                        '{ interfaceName, numFuncs, makeRouter } — got ' + JSON.stringify(spec),
                );
            }
            const providerHandle = rg.driver.registerHostProvider(
                spec.interfaceName,
                spec.numFuncs,
            );
            rg.driver.registerRouter(providerHandle, spec.makeRouter());
            imports.push({ interfaceName: spec.interfaceName, providerHandle });
        }

        const instanceHandle = await rg.driver.instantiateWithImports(
            componentHandle,
            imports,
        );

        const boot = {
            driver: rg.driver,
            module: rg.module ?? null,
            componentHandle,
            instanceHandle,
        };
        this._bootCache.set(composedWasm, boot);
        return boot;
    }

    async _loadRuntimeGuest() {
        if (this._runtimeGuestBytes) return this._runtimeGuestBytes;
        if (this._runtimeGuestUrl) {
            const response = await fetch(this._runtimeGuestUrl);
            if (!response.ok) {
                throw new Error(
                    `WasmosBrowserInvoker: fetch ${this._runtimeGuestUrl} failed with ${response.status}`,
                );
            }
            const buffer = await response.arrayBuffer();
            this._runtimeGuestBytes = new Uint8Array(buffer);
            return this._runtimeGuestBytes;
        }
        // Last-resort: try the readRuntimeGuestBytes re-export
        // (Node-side callers can use that instead of fetch).
        const wb = this._wasmosBrowser;
        if (typeof wb.readRuntimeGuestBytes === 'function') {
            return await wb.readRuntimeGuestBytes();
        }
        throw new Error(
            'WasmosBrowserInvoker: no runtime-guest source — pass runtimeGuestUrl or runtimeGuestBytes',
        );
    }
}

// -----------------------------------------------------------
// jco bridge (ahead-of-time transpile flow)
// -----------------------------------------------------------

/**
 * Invoker backed by a JS module produced by `jco transpile`
 * ahead of time.
 *
 * # Setup (build-time step, run once)
 *
 * ```sh
 * npx jco transpile <cmp>/composed/pipeline.wasm -o ./transpiled/
 * ```
 *
 * This emits an ESM module that imports host functions and
 * exports the WIT interfaces. Pass its dynamically-imported
 * value in:
 *
 * ```js
 * const transpiled = await import('./transpiled/pipeline.js');
 * const invoker = new JcoInvoker({ transpiled });
 * ```
 *
 * # Why ahead-of-time
 *
 * Runtime transpile with `@bytecodealliance/jco` in the browser
 * needs the jco WASM bundle + tokio + web streams — a
 * ~10 MiB dependency chain. Ahead-of-time transpile at CI time
 * ships a pre-transpiled JS module that runs anywhere without
 * that overhead. Slice 9c can add a runtime-transpile variant
 * if a caller needs "point at any .cognition and it runs"
 * without a CI pre-step.
 */
export class JcoInvoker {
    /**
     * @param {object} options
     * @param {object} options.transpiled - dynamic-imported jco output
     * @param {object} [options.hosts] - host import functions the transpiled module needs
     */
    constructor(options = {}) {
        if (!options.transpiled) {
            throw new Error(
                'JcoInvoker: options.transpiled required (dynamic import of the jco-transpiled JS module)',
            );
        }
        this._transpiled = options.transpiled;
        this._hosts = options.hosts ?? {};
    }

    /**
     * @param {string} verb
     * @param {any} params
     * @param {InvokerContext} ctx
     */
    async invoke(verb, params, ctx) {
        const iface = ctx.interface;
        if (!iface) {
            throw new Error(
                'JcoInvoker: ctx.interface required — Pipeline injects it from the task adapter',
            );
        }
        // The jco-transpiled module exposes each WIT interface
        // under a namespace named after the interface path. E.g.
        // for `tegmentum:ai/speech` it's `tegmentum.ai.speech`;
        // for `tegmentum:ai/text-generation` it's
        // `tegmentum.ai.textGeneration` (jco kebab→camel).
        const namespace = this._resolveInterfaceNamespace(iface);
        const fn = namespace?.[camelCase(verb)];
        if (typeof fn !== 'function') {
            throw new Error(
                `JcoInvoker: transpiled module has no export for ${JSON.stringify(iface)}.${verb}`,
            );
        }
        // WIT verbs with named-record params destructure into
        // positional args at the jco boundary. Params are passed
        // through verbatim — the caller (task adapter) is
        // responsible for producing a shape jco expects.
        return await fn(params);
    }

    _resolveInterfaceNamespace(iface) {
        // Split "tegmentum:ai/speech" → ["tegmentum", "ai", "speech"]
        const parts = iface.replace(':', '/').split('/');
        let cur = this._transpiled;
        for (const raw of parts) {
            const key = camelCase(raw);
            cur = cur?.[key];
            if (cur == null) return null;
        }
        return cur;
    }
}

function camelCase(s) {
    return s.replace(/[-_]([a-z0-9])/g, (_, c) => c.toUpperCase());
}

// -----------------------------------------------------------
// Mock invoker (testing use — verify pipeline shape)
// -----------------------------------------------------------

/**
 * Invoker that returns a canned response per verb. Useful for
 * testing the pipeline() → adapter → invoker → shapeOutput
 * chain without a real runtime.
 */
export class MockInvoker {
    /**
     * @param {Record<string, any>} responses - verb → canned return value or (params, ctx) → return
     */
    constructor(responses = {}) {
        this._responses = responses;
        this._calls = [];
    }

    async invoke(verb, params, ctx) {
        this._calls.push({ verb, params, ctx });
        if (!(verb in this._responses)) {
            throw new Error(
                `MockInvoker: no canned response for verb ${JSON.stringify(verb)}. ` +
                    `Add via constructor: new MockInvoker({${verb}: yourCannedReturn})`,
            );
        }
        const response = this._responses[verb];
        if (typeof response === 'function') {
            return response(params, ctx);
        }
        return response;
    }

    /** Introspect what invocations were captured — useful for tests. */
    get calls() {
        return this._calls;
    }
}
