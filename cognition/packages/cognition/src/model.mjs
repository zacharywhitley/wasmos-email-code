// §55 Browser API — model-first `cognition.load(...)`.
//
// The framework's spec §55 asks for this exact shape:
//
//     import { cognition } from '@tegmentum/cognition';
//     const model = await cognition.load('openai/whisper-small');
//     console.log(model.capabilities);
//     const result = await model.transcribe(audio);
//
// This module provides that shape. It's a thin wrapper around
// the shipped capability functions in `./capability.mjs` +
// the `Cmp` handle in `./cmp.mjs`.
//
// A `Model` handle carries:
//   - `capabilities`  — Array<string> of TRI-labelled capabilities
//                       the CMP advertises
//   - `capability(name)` — return a callable bound to that capability
//   - shortcut methods `transcribe / embed / chat / synthesize /
//     classify / detect / recognize / phonemize` — each delegates to
//     the equivalent capability function when the CMP declares it,
//     otherwise throws `CapabilityUnavailableError`.

import { openCmp, openCmpFromUrl } from './cmp.mjs';
import {
    embed as embedCapability,
    classify as classifyCapability,
    detect as detectCapability,
    recognize as recognizeCapability,
    transcribe as transcribeCapability,
    synthesize as synthesizeCapability,
    phonemize as phonemizeCapability,
} from './capability.mjs';
import { generate, chat } from './llm.mjs';

/**
 * Thrown when a caller invokes a capability shortcut method
 * for a capability the CMP doesn't declare.
 */
export class CapabilityUnavailableError extends Error {
    constructor(capability, declared) {
        super(
            `capability ${capability} not declared by this model — ` +
            `declared: [${declared.join(', ') || '<none>'}]`
        );
        this.name = 'CapabilityUnavailableError';
        this.capability = capability;
        this.declared = declared;
    }
}

/**
 * Thrown when `load()` can't figure out how to interpret its
 * first arg (bare identifier, URL, Cmp, or ArrayBuffer).
 */
export class LoadError extends Error {
    constructor(msg) {
        super(msg);
        this.name = 'LoadError';
    }
}

/**
 * Map of capability TRI (or short name) → the capability
 * function to invoke on `Model.capability(name)`. The full TRI
 * `tegmentum:ai/<name>@X.Y.Z` and its short form both resolve.
 */
const CAPABILITY_FUNCTIONS = {
    embed: embedCapability,
    classify: classifyCapability,
    detect: detectCapability,
    recognize: recognizeCapability,
    transcribe: transcribeCapability,
    synthesize: synthesizeCapability,
    phonemize: phonemizeCapability,
    // §26 LLM verbs — proxied through llm.mjs.
    generate: generate,
    chat: chat,
};

/**
 * A `Model` handle — the §55 return type of `cognition.load()`.
 * Instantiated internally; callers use `load()` rather than
 * `new Model(...)`.
 */
export class Model {
    /**
     * @param {object} params
     * @param {object} params.cmp — Cmp handle from `openCmp*()`.
     * @param {object} params.invoker — the JcoInvoker /
     *     WasmosBrowserInvoker instance driving component calls.
     * @param {object} [params.resolver] — ArtifactResolver for
     *     xet:// references.
     * @param {string[]} params.capabilities — capability short
     *     names the CMP declares.
     */
    constructor({ cmp, invoker, resolver, capabilities }) {
        this._cmp = cmp;
        this._invoker = invoker;
        this._resolver = resolver;
        this.capabilities = capabilities;
    }

    /**
     * Return true if the CMP declares `name` (short name like
     * `transcribe` or full TRI).
     */
    supports(name) {
        return capabilityAliases(name).some((alias) =>
            this.capabilities.includes(alias),
        );
    }

    /**
     * Return a callable bound to the given capability. Throws
     * `CapabilityUnavailableError` if the CMP doesn't declare
     * it. The callable's signature mirrors the underlying
     * capability function — e.g. `capability('transcribe')`
     * returns `(audio, options) => Promise<...>`.
     */
    capability(name) {
        if (!this.supports(name)) {
            throw new CapabilityUnavailableError(name, this.capabilities);
        }
        const fn = CAPABILITY_FUNCTIONS[canonicalName(name)];
        if (!fn) {
            throw new CapabilityUnavailableError(name, this.capabilities);
        }
        return this._bind(fn);
    }

    /** §55 shortcut: transcribe(audio, options). */
    async transcribe(audio, options = {}) {
        this._requireCapability('transcribe');
        return transcribeCapability(audio, this._ctx(), options);
    }

    /** §55 shortcut: embed(input). */
    async embed(input) {
        this._requireCapability('embed');
        return embedCapability(input, this._ctx());
    }

    /** §55 shortcut: classify(image, options). */
    async classify(image, options = {}) {
        this._requireCapability('classify');
        return classifyCapability(image, this._ctx(), options);
    }

    /** §55 shortcut: detect(image, options). */
    async detect(image, options = {}) {
        this._requireCapability('detect');
        return detectCapability(image, this._ctx(), options);
    }

    /** §55 shortcut: recognize(image, options). */
    async recognize(image, options = {}) {
        this._requireCapability('recognize');
        return recognizeCapability(image, this._ctx(), options);
    }

    /** §55 shortcut: synthesize(text, options). */
    async synthesize(text, options = {}) {
        this._requireCapability('synthesize');
        return synthesizeCapability(text, this._ctx(), options);
    }

    /** §55 shortcut: phonemize(text, voice). */
    async phonemize(text, voice) {
        this._requireCapability('phonemize');
        return phonemizeCapability(text, voice, this._ctx());
    }

    /** §55 shortcut: chat(messages, options) — LLM verb. */
    async chat(messages, options = {}) {
        this._requireCapability('chat');
        return chat(messages, options, this._ctx());
    }

    /** §55 shortcut: generate(prompt, options) — LLM verb. */
    async generate(prompt, options = {}) {
        this._requireCapability('generate');
        return generate(prompt, options, this._ctx());
    }

    _requireCapability(name) {
        if (!this.supports(name)) {
            throw new CapabilityUnavailableError(name, this.capabilities);
        }
    }

    _ctx() {
        return {
            cmp: this._cmp,
            invoker: this._invoker,
            resolver: this._resolver,
        };
    }

    _bind(fn) {
        const ctx = this._ctx();
        return (...args) => fn(...args, ctx);
    }
}

/**
 * §55 entry point: `cognition.load(ref, options)`.
 *
 * `ref` can be:
 *   - A `Cmp` handle from `openCmp()` — used verbatim.
 *   - A URL string (starts with `http://` / `https://` / `file://`)
 *     — fetched + parsed via `openCmpFromUrl`.
 *   - An ArrayBuffer / Uint8Array — parsed via `openCmp`.
 *   - A bare identifier like `"openai/whisper-small"` — resolved
 *     via `options.resolveIdentifier(id)` if the caller provides
 *     one, otherwise throws `LoadError` pointing at the missing
 *     resolver.
 *
 * `options`:
 *   - `invoker` — REQUIRED. The JcoInvoker /
 *     WasmosBrowserInvoker instance driving component calls.
 *   - `resolver` — optional ArtifactResolver for xet:// pointers.
 *   - `resolveIdentifier(id)` — optional async function that turns
 *     a bare identifier into a Cmp / URL / bytes. When set,
 *     `load("openai/whisper-small")` calls this first.
 *
 * @returns {Promise<Model>}
 */
export async function load(ref, options = {}) {
    if (!options.invoker) {
        throw new LoadError(
            'load(): options.invoker is required (JcoInvoker / WasmosBrowserInvoker / MockInvoker)',
        );
    }
    const cmp = await resolveCmp(ref, options);
    const capabilities = extractCapabilities(cmp);
    return new Model({
        cmp,
        invoker: options.invoker,
        resolver: options.resolver,
        capabilities,
    });
}

async function resolveCmp(ref, options) {
    // Cmp handle — already parsed.
    if (isCmp(ref)) {
        return ref;
    }
    // ArrayBuffer / Uint8Array — parse directly.
    if (ref instanceof ArrayBuffer || ref instanceof Uint8Array) {
        return openCmp(ref);
    }
    if (typeof ref === 'string') {
        // URL.
        if (
            ref.startsWith('http://') ||
            ref.startsWith('https://') ||
            ref.startsWith('file://')
        ) {
            return openCmpFromUrl(ref);
        }
        // Bare identifier — needs resolver.
        if (typeof options.resolveIdentifier === 'function') {
            const resolved = await options.resolveIdentifier(ref);
            return resolveCmp(resolved, {
                ...options,
                resolveIdentifier: undefined,
            });
        }
        throw new LoadError(
            `load(${JSON.stringify(ref)}): bare identifier needs ` +
            `options.resolveIdentifier(id) — expected a URL or a Cmp handle`,
        );
    }
    throw new LoadError(
        `load(): unsupported ref type ${typeof ref} — expected Cmp, URL, ArrayBuffer, or identifier string`,
    );
}

function isCmp(x) {
    return (
        x != null &&
        typeof x === 'object' &&
        typeof x.capabilities === 'function' &&
        typeof x.componentBytes === 'function'
    );
}

/**
 * Extract capability short-names from a Cmp. Handles both the
 * `Cmp` handle shape (`capabilities()` method returning
 * `[{ id, ... }]`) and the plain object shape tests use.
 */
function extractCapabilities(cmp) {
    const raw = typeof cmp.capabilities === 'function' ? cmp.capabilities() : [];
    const shortNames = new Set();
    for (const entry of raw) {
        const id = typeof entry === 'string' ? entry : entry?.id;
        if (!id) continue;
        // Extract the trailing name segment before `@version`.
        // Handles `tegmentum:ai/embed@0.1.0`, `cognition:classify@1.0.0`,
        // `cognition:llm-chat@1.0.0`, and cognitionc-native
        // `teg:capability/cognition/detect-objects@sha256:…` shapes.
        const beforeVersion = id.split('@')[0];
        const lastSegment = beforeVersion
            .split(/[:/]/)
            .filter((s) => s.length > 0)
            .pop();
        if (lastSegment && lastSegment !== 'ai' && lastSegment !== 'cognition') {
            shortNames.add(canonicalName(lastSegment));
        } else {
            // Fall back to the full id when parsing yields
            // nothing useful — a caller can still resolve it
            // exactly through Model.capability(id).
            shortNames.add(id);
        }
    }
    return Array.from(shortNames);
}

/**
 * Every alias a capability answers to — short name plus common
 * long-name synonyms.
 */
function capabilityAliases(name) {
    const canon = canonicalName(name);
    const set = new Set([canon, name]);
    // Well-known synonyms so `supports('automatic-speech-recognition')`
    // matches `transcribe`.
    const synonyms = {
        transcribe: ['transcription', 'asr', 'automatic-speech-recognition'],
        embed: ['embedding', 'feature-extraction', 'embeddings'],
        classify: ['classification', 'image-classification'],
        detect: ['detection', 'object-detection', 'vision'],
        recognize: ['ocr', 'text-recognition'],
        synthesize: ['tts', 'text-to-speech', 'speech'],
        phonemize: ['phonemization'],
        chat: ['chat-completion'],
        generate: ['text-generation', 'completion'],
    };
    if (synonyms[canon]) {
        for (const s of synonyms[canon]) set.add(s);
    }
    return Array.from(set);
}

/**
 * Reduce any capability alias to its canonical short name — the
 * key used in `CAPABILITY_FUNCTIONS`.
 */
function canonicalName(name) {
    const s = String(name);
    // Strip TRI namespace prefixes if present.
    const stripped = s.replace(/^(?:tegmentum:ai|cognition):/, '').replace(/@.*$/, '').replace(/^([\w-]+)\/[\w-]+$/, '$1');
    // Reverse-map long synonyms to short names.
    const backMap = {
        transcription: 'transcribe',
        asr: 'transcribe',
        'automatic-speech-recognition': 'transcribe',
        embedding: 'embed',
        embeddings: 'embed',
        'feature-extraction': 'embed',
        classification: 'classify',
        'image-classification': 'classify',
        detection: 'detect',
        'object-detection': 'detect',
        vision: 'detect',
        ocr: 'recognize',
        'text-recognition': 'recognize',
        tts: 'synthesize',
        'text-to-speech': 'synthesize',
        speech: 'synthesize',
        phonemization: 'phonemize',
        'chat-completion': 'chat',
        'text-generation': 'generate',
        completion: 'generate',
    };
    return backMap[stripped] || stripped;
}

// Test-visible helpers — exported only for the unit tests in
// `test/model.test.mjs`. Not part of the public API contract.
export const __test_only__ = {
    extractCapabilities,
    capabilityAliases,
    canonicalName,
    isCmp,
};
