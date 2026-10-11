// Per-task adapter functions — Transformers.js-shape task
// input → shape the composed wasm's WIT verb expects.
//
// Slice 10b of framework #10. Slice 10a shipped the task
// registry (TASK_TO_CAPABILITY) + the Pipeline mock; this
// slice adds the concrete input→verb mapping so a downstream
// browser wasm runtime (slice 9b) only has to plug the
// invocation seam.
//
// Each adapter has the shape:
//
//   {
//       task: 'automatic-speech-recognition',
//       capability: 'tegmentum:ai/transcribe@0.1.0',
//       // Method the WIT interface exports.
//       verb: 'transcribe',
//       // Maps user-facing input to WIT verb params tuple.
//       prepareInput(userInput, options) -> witParams,
//       // Maps WIT return to user-facing shape.
//       shapeOutput(witReturn) -> taskOutput,
//   }
//
// The Pipeline mock in slice 10a returned a plan; this slice
// makes Pipeline.call resolve the adapter + call
// prepareInput / shapeOutput around a caller-provided
// invoker function (slice 9b will inject wasmtime-web).

/**
 * Registry keyed by task slug. Same keys as
 * TASK_TO_CAPABILITY.
 */
export const TASK_ADAPTERS = Object.freeze({
    'automatic-speech-recognition': {
        task: 'automatic-speech-recognition',
        capability: 'tegmentum:ai/transcribe@0.1.0',
        verb: 'transcribe',
        prepareInput(input, options = {}) {
            const audio = coerceToAudioBytes(input);
            return {
                audio,
                language: options.language ?? null,
                task: options.task ?? 'transcribe', // 'transcribe' | 'translate'
                temperature: options.temperature ?? null,
                initial_prompt: options.initial_prompt ?? null,
            };
        },
        shapeOutput(ret) {
            if (typeof ret === 'string') return { text: ret };
            return {
                text: ret.text ?? '',
                segments: ret.segments ?? [],
                language: ret.language ?? null,
            };
        },
    },

    'text-to-speech': {
        task: 'text-to-speech',
        capability: 'tegmentum:ai/speech@0.1.0',
        verb: 'synthesize',
        prepareInput(input, options = {}) {
            if (typeof input !== 'string') {
                throw new Error(
                    'text-to-speech: input must be a string',
                );
            }
            return {
                text: input,
                voice: options.voice ?? null,
                language: options.language ?? null,
                speed: options.speed ?? null,
                variation: options.variation ?? null,
                seed: options.seed ?? null,
            };
        },
        shapeOutput(ret) {
            // Composed piper returns { sample-rate, channels,
            // samples: Float32Array }. Slice to task-friendly
            // shape.
            return {
                audio: ret.samples ?? new Float32Array(),
                sampleRate: ret['sample-rate'] ?? ret.sampleRate,
                channels: ret.channels ?? 1,
            };
        },
    },

    'feature-extraction': {
        task: 'feature-extraction',
        capability: 'tegmentum:ai/embed@0.1.0',
        verb: 'embed',
        prepareInput(input, _options = {}) {
            if (typeof input !== 'string' && !Array.isArray(input)) {
                throw new Error(
                    'feature-extraction: input must be a string or array of strings',
                );
            }
            return { text: Array.isArray(input) ? input : [input] };
        },
        shapeOutput(ret) {
            // Composed embed returns list<list<f32>>. Task
            // shape returns array-of-arrays (one vector per
            // input string).
            if (Array.isArray(ret)) return ret;
            return ret.embeddings ?? ret;
        },
    },

    // sentence-similarity is feature-extraction + cosine.
    // Slice 10b returns the raw vectors; the caller can
    // compute similarity. Slice 10c adds a similarity
    // convenience if requested.
    'sentence-similarity': {
        task: 'sentence-similarity',
        capability: 'tegmentum:ai/embed@0.1.0',
        verb: 'embed',
        prepareInput(input, _options = {}) {
            if (!input || typeof input !== 'object') {
                throw new Error(
                    'sentence-similarity: input must be {source_sentence, sentences}',
                );
            }
            const { source_sentence, sentences } = input;
            if (typeof source_sentence !== 'string' || !Array.isArray(sentences)) {
                throw new Error(
                    'sentence-similarity: {source_sentence: string, sentences: string[]}',
                );
            }
            return { text: [source_sentence, ...sentences] };
        },
        shapeOutput(ret) {
            const vectors = Array.isArray(ret) ? ret : ret.embeddings ?? [];
            if (vectors.length < 2) return { similarities: [] };
            const [src, ...rest] = vectors;
            return {
                similarities: rest.map((v) => cosineSimilarity(src, v)),
            };
        },
    },

    'text-generation': {
        task: 'text-generation',
        capability: 'tegmentum:ai/text-generation@0.1.0',
        verb: 'generate',
        prepareInput(input, options = {}) {
            if (typeof input !== 'string') {
                throw new Error('text-generation: input must be a string prompt');
            }
            return {
                prompt: input,
                options: {
                    'max-tokens': options.max_new_tokens ?? options.max_tokens ?? null,
                    temperature: options.temperature ?? null,
                    'top-p': options.top_p ?? null,
                    'top-k': options.top_k ?? null,
                    seed: options.seed ?? null,
                    'stop-sequences': options.stop ?? null,
                },
            };
        },
        shapeOutput(ret) {
            // WIT returns list<event>: token/done/error. Slice
            // 10b concatenates token strings for the batch
            // return; slice 10c adds an async iterator adapter
            // for streaming consumers.
            if (typeof ret === 'string') {
                return { generated_text: ret };
            }
            if (Array.isArray(ret)) {
                const text = ret
                    .filter((e) => e && typeof e === 'object' && e.token)
                    .map((e) => e.token)
                    .join('');
                const done = ret.find((e) => e && e.done);
                return {
                    generated_text: text,
                    stop_reason: done?.done ?? null,
                };
            }
            return { generated_text: ret.text ?? '' };
        },
    },

    // text2text-generation shares the LLM surface today.
    'text2text-generation': {
        task: 'text2text-generation',
        capability: 'tegmentum:ai/text-generation@0.1.0',
        verb: 'generate',
        prepareInput(input, options = {}) {
            return TASK_ADAPTERS['text-generation'].prepareInput(input, options);
        },
        shapeOutput(ret) {
            return TASK_ADAPTERS['text-generation'].shapeOutput(ret);
        },
    },

    chat: {
        task: 'chat',
        capability: 'tegmentum:ai/text-generation@0.1.0',
        verb: 'generate',
        prepareInput(messages, options = {}) {
            if (!Array.isArray(messages)) {
                throw new Error(
                    'chat: input must be an array of {role, content} messages',
                );
            }
            // Slice 10b: naive concatenation. Slice 10c wires
            // proper chat templates via cognition-llm's
            // ChatTemplate registry.
            const prompt = messages
                .map((m) => `${(m.role ?? 'user').toUpperCase()}: ${m.content ?? ''}`)
                .join('\n');
            return TASK_ADAPTERS['text-generation'].prepareInput(prompt, options);
        },
        shapeOutput(ret) {
            const inner = TASK_ADAPTERS['text-generation'].shapeOutput(ret);
            return {
                message: { role: 'assistant', content: inner.generated_text },
                stop_reason: inner.stop_reason,
            };
        },
    },
});

/**
 * Look up an adapter by task slug.
 * @param {string} task
 */
export function findAdapter(task) {
    return TASK_ADAPTERS[task] ?? null;
}

// ------------------------------------------------------------
// helpers
// ------------------------------------------------------------

function coerceToAudioBytes(input) {
    if (input instanceof Uint8Array) return input;
    if (input instanceof ArrayBuffer) return new Uint8Array(input);
    if (typeof Blob !== 'undefined' && input instanceof Blob) {
        throw new Error(
            'automatic-speech-recognition: convert Blob to Uint8Array via `new Uint8Array(await blob.arrayBuffer())` first',
        );
    }
    if (
        typeof AudioBuffer !== 'undefined' &&
        input instanceof AudioBuffer
    ) {
        // Convert AudioBuffer's f32 samples to a raw byte
        // buffer. Whisper expects raw f32 mono at 16 kHz;
        // resampling isn't our job here (users use
        // Web Audio's OfflineAudioContext for that upstream).
        const channels = input.numberOfChannels;
        const frames = input.length;
        const flat = new Float32Array(frames);
        if (channels === 1) {
            flat.set(input.getChannelData(0));
        } else {
            // Downmix to mono by averaging channels.
            for (let ch = 0; ch < channels; ch += 1) {
                const src = input.getChannelData(ch);
                for (let i = 0; i < frames; i += 1) flat[i] += src[i] / channels;
            }
        }
        return new Uint8Array(flat.buffer);
    }
    throw new Error(
        'automatic-speech-recognition: input must be Uint8Array, ArrayBuffer, or AudioBuffer',
    );
}

function cosineSimilarity(a, b) {
    if (!a || !b || a.length !== b.length) return 0;
    let dot = 0;
    let na = 0;
    let nb = 0;
    for (let i = 0; i < a.length; i += 1) {
        dot += a[i] * b[i];
        na += a[i] * a[i];
        nb += b[i] * b[i];
    }
    if (na === 0 || nb === 0) return 0;
    return dot / (Math.sqrt(na) * Math.sqrt(nb));
}
