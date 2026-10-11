// Transformers.js-shape pipeline(task, model) facade — the
// user-visible entry point per framework §33 and semantic-
// model queue #10.
//
// Usage sketch:
//
//     import { pipeline, MemoryArtifactResolver } from '@tegmentum/cognition';
//     const resolver = new MemoryArtifactResolver();
//     // populate resolver via HF Xet fetch or upload...
//     const asr = await pipeline('automatic-speech-recognition',
//                                'openai/whisper-tiny',
//                                { resolver });
//     const text = await asr(audioBuffer);
//
// Slice split (this crate is slice 9a/10a):
//   - 9a (SHIPPED): CMP loader + ArtifactResolver interfaces
//     + task-to-capability registry.
//   - 9b: browser-side wasmtime-equivalent shim (via
//     wasmos-browser or a lightweight jco runtime) that
//     actually instantiates the composed wasm.
//   - 10b: per-task adapter functions (asr, text-classifier,
//     embed, generate, tts) mapping task-shape inputs to WIT
//     verb params.
//
// This slice ships the FACADE + a mock Pipeline that
// reports its plan without executing. Real execution lands
// with 9b + 10b.

import { openCmp, openCmpFromUrl } from './cmp.mjs';
import { findAdapter } from './adapters.mjs';

/**
 * Task registry — maps Transformers.js-style task slugs to
 * the CMP capability TRI they need. When `pipeline()`
 * resolves a task, it looks up the TRI here and refuses to
 * run against a CMP that doesn't advertise that capability.
 */
export const TASK_TO_CAPABILITY = Object.freeze({
    'automatic-speech-recognition': 'tegmentum:ai/transcribe@0.1.0',
    'text-to-speech': 'tegmentum:ai/speech@0.1.0',
    'feature-extraction': 'tegmentum:ai/embed@0.1.0',
    'sentence-similarity': 'tegmentum:ai/embed@0.1.0',
    'text-generation': 'tegmentum:ai/text-generation@0.1.0',
    'text2text-generation': 'tegmentum:ai/text-generation@0.1.0',
    'chat': 'tegmentum:ai/text-generation@0.1.0',
});

/**
 * Result of a pipeline() call — a callable that dispatches
 * per-task input to the composed wasm's WIT verb.
 * Slice-9a version reports its intent + returns a mock
 * response; slice-9b wires real wasm instantiation.
 */
export class Pipeline {
    constructor({ task, capability, cmp, resolver, invoker = null, mock = true }) {
        this.task = task;
        this.capability = capability;
        this.cmp = cmp;
        this.resolver = resolver;
        this._invoker = invoker;
        this._mock = mock;
    }

    /**
     * Invoke the pipeline.
     *
     * With no invoker wired (`_invoker == null`): returns a
     * plan object with the WIT verb + prepared params the
     * runtime WOULD call. Useful for testing + shape
     * inspection.
     *
     * With an invoker (slice 9b wires it): calls
     * `invoker.invoke(verb, params)` on the composed wasm
     * and passes the return through the task's shapeOutput.
     *
     * @param {any} input
     * @param {object} [options]
     */
    async call(input, options = {}) {
        const adapter = findAdapter(this.task);
        if (!adapter) {
            throw new Error(
                `Pipeline: no adapter registered for task ${JSON.stringify(this.task)}`,
            );
        }
        const witParams = adapter.prepareInput(input, options);
        if (this._mock || !this._invoker) {
            return {
                task: this.task,
                capability: this.capability,
                verb: adapter.verb,
                params: witParams,
                input_summary: summarizeInput(input),
                options,
                note:
                    'pipeline.mjs slice 10b — adapter has prepared WIT params; ' +
                    'slice 9b (browser wasm runtime) wires the composed-wasm ' +
                    'invocation. Today this returns the plan without executing.',
            };
        }
        const witReturn = await this._invoker.invoke(
            adapter.verb,
            witParams,
            {
                composedWasm: this.cmp.composedWasm,
                resolver: this.resolver,
                // Fully-qualified WIT interface name — slice 9b
                // consumers (WasmosBrowserInvoker / JcoInvoker)
                // look up the right export off this. Derived from
                // the capability TRI by stripping the @version
                // suffix: "tegmentum:ai/speech@0.1.0" → "tegmentum:ai/speech".
                interface: this.capability.replace(/@[^@]+$/, ''),
                capability: this.capability,
                cmp: this.cmp,
                options,
            },
        );
        return adapter.shapeOutput(witReturn);
    }
}

// Make Pipeline callable: `const p = await pipeline(...); await p(input)`.
function makeCallable(pipe) {
    const fn = (input, options) => pipe.call(input, options);
    fn.task = pipe.task;
    fn.capability = pipe.capability;
    fn.cmp = pipe.cmp;
    fn.pipeline = pipe;
    return fn;
}

/**
 * Transformers.js-shape entry point.
 *
 *   pipeline(task, model_ref, { resolver, source }) -> callable
 *
 * `task` is a slug in TASK_TO_CAPABILITY.
 * `model_ref` is either a URL to a .cognition archive OR a
 * Uint8Array of archive bytes; a HuggingFace repo slug
 * (e.g. "openai/whisper-tiny") resolves against a base URL
 * that a cognition-hub fronts. When given a HF slug without
 * a hub, the caller must first `fetch-hf` + `import-hf` +
 * `pack` via cognitionc to produce the archive.
 *
 * @param {string} task
 * @param {string | Uint8Array} modelRef
 * @param {object} [options]
 * @param {{ resolve(pointerOrHex: string): Promise<Uint8Array> }} [options.resolver]
 * @param {string} [options.hubBaseUrl] - When model_ref is a slug, prepend this.
 * @param {boolean} [options.mock] - Force mock even when a runtime exists.
 * @returns {Promise<(input: any, opts?: any) => Promise<any>>}
 */
export async function pipeline(task, modelRef, options = {}) {
    const capability = TASK_TO_CAPABILITY[task];
    if (!capability) {
        const available = Object.keys(TASK_TO_CAPABILITY).sort().join(', ');
        throw new Error(
            `pipeline: unknown task ${JSON.stringify(task)}. Available: ${available}`,
        );
    }

    let cmp;
    if (modelRef instanceof Uint8Array || modelRef instanceof ArrayBuffer) {
        cmp = await openCmp(modelRef);
    } else if (typeof modelRef === 'string') {
        const url = looksLikeUrl(modelRef)
            ? modelRef
            : `${options.hubBaseUrl ?? 'https://cognition-hub.local'}/${modelRef}.cognition.zip`;
        cmp = await openCmpFromUrl(url);
    } else {
        throw new Error(
            'pipeline: model_ref must be a URL, HF slug, or Uint8Array of archive bytes',
        );
    }

    if (!cmp.hasCapability(capability)) {
        const advertised = cmp
            .capabilities()
            .map((c) => c.interface)
            .join(', ');
        throw new Error(
            `pipeline: task ${JSON.stringify(task)} needs capability ` +
                `${capability}, but CMP advertises: ${advertised || '<none>'}`,
        );
    }

    const p = new Pipeline({
        task,
        capability,
        cmp,
        resolver: options.resolver,
        invoker: options.invoker ?? null,
        mock: options.mock ?? options.invoker == null,
    });
    return makeCallable(p);
}

function summarizeInput(input) {
    if (input == null) return { type: 'null' };
    if (typeof input === 'string') {
        return { type: 'string', length: input.length };
    }
    if (input instanceof Uint8Array) {
        return { type: 'bytes', length: input.length };
    }
    if (Array.isArray(input)) {
        return { type: 'array', length: input.length };
    }
    return { type: typeof input };
}

function looksLikeUrl(s) {
    return /^https?:\/\//.test(s);
}
