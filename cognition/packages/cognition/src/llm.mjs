// LLM API — the ergonomic JS wrapper around the WIT LLM
// runtime surface exported by a composed .cognition archive.
//
// Contract mirror — matches the REAL WIT surface at
// `crates/cognition-text-generation-component/wit/deps/tegmentum-ai/
// text-generation.wit`:
//
//   interface text-generation {
//       variant event { token(string), done(stop-reason), error(string) }
//       enum stop-reason { stop-token, max-tokens, cancelled, out-of-cache }
//       record sampling-options {
//           max-tokens, temperature, top-p, top-k, seed, stop-sequences
//       }
//       generate: func(prompt: string, options: sampling-options) -> list<event>
//       embed:    func(text: string)                              -> list<f32>
//   }
//
// The interface is deliberately single-shot + stateless: no
// sessions, no chat templating on the WIT boundary, no
// batched embed. Chat templating + session management are
// Rust-side concerns handled by cognition-llm before + after
// the WIT call. If you want session-scoped decoding, wire a
// session-aware WIT interface (there is none today) and add a
// sibling wrapper.
//
// An earlier draft of this file exposed a `LlmSession` class
// with `open-session`, `chat`, `chat-stream`, `reset-session`,
// `close-session` verbs. None of those exist in the WIT. The
// class was speculative and has been replaced with the two
// functions that match reality: `generate` and `embed`.

/**
 * A single message role. Present for parity with chat APIs;
 * `formatMessages()` below concatenates a `messages` list into
 * a single prompt string the WIT `generate` verb accepts.
 *
 * @typedef {'system' | 'user' | 'assistant'} Role
 */

/**
 * A chat message. `content` is a string; the caller does any
 * multimodal shaping (image + text) via a WIT interface that
 * accepts a richer input — no such interface exists today.
 *
 * @typedef {Object} Message
 * @property {Role} role
 * @property {string} content
 */

/**
 * Sampling knobs passed through to the WIT `sampling-options`
 * record. All fields optional — the backend picks defaults.
 *
 * @typedef {Object} SamplingOptions
 * @property {number} [maxTokens]
 * @property {number} [temperature]
 * @property {number} [topP]
 * @property {number} [topK]
 * @property {number|bigint} [seed]
 * @property {string[]} [stopSequences]
 */

/**
 * One decoded event from the WIT `event` variant.
 * `token` = a decoded UTF-8 token (already detokenized).
 * `done` = terminal normal stop; `reason` is a `stop-reason`.
 * `error` = terminal error; `message` is the substrate text.
 *
 * @typedef {{ kind: 'token', text: string } | { kind: 'done', reason: string } | { kind: 'error', message: string }} GenerationEvent
 */

/**
 * Result of a synchronous `generate` call: every event the
 * WIT `list<event>` return delivered, plus a top-level
 * `text` field concatenating every `token(...)` event for
 * caller convenience.
 *
 * @typedef {Object} GenerationResult
 * @property {string} text
 * @property {string|null} finishReason -- 'stop-token' | 'max-tokens' | 'cancelled' | 'out-of-cache' | null
 * @property {GenerationEvent[]} events
 */

/**
 * Invoke the composed component's `tegmentum:ai/text-generation.generate`
 * verb. Prompt is UTF-8; sampling knobs pass through verbatim.
 *
 * Returns the full event list plus a joined `text`. The WIT
 * shape is not a stream — the composed component returns the
 * full list. For a streaming shape, use `generateStream`
 * below, which drains the same list one event at a time.
 *
 * @param {string} prompt
 * @param {Object} args
 * @param {any} args.cmp                - Parsed CMP (from openCmp / openCmpFromUrl)
 * @param {any} args.invoker            - WIT invoker (WasmosBrowserInvoker | MockInvoker)
 * @param {any} [args.resolver]         - Optional xet:// resolver
 * @param {SamplingOptions} [args.options]
 * @returns {Promise<GenerationResult>}
 */
export async function generate(prompt, args) {
    requireArgs(args);
    const capability = 'tegmentum:ai/text-generation@0.1.0';
    const ctx = buildCtx(capability, args);
    const witParams = {
        prompt,
        options: normalizeSamplingOptions(args.options ?? {}),
    };
    const witReturn = await args.invoker.invoke('generate', witParams, ctx);
    return shapeGenerationResult(witReturn);
}

/**
 * Streaming shape over the same `generate` verb — yields each
 * WIT `event` as it comes off the list. The WIT verb doesn't
 * actually stream today (it returns the full `list<event>`),
 * but the async-iterable shape lets callers write consumer
 * code that will work unchanged if the WIT ever grows a real
 * `stream<event>` return.
 *
 * @param {string} prompt
 * @param {Object} args
 * @yields {GenerationEvent}
 */
export async function* generateStream(prompt, args) {
    const result = await generate(prompt, args);
    for (const ev of result.events) {
        yield ev;
    }
}

/**
 * Format a `Message[]` list into the single prompt string
 * WIT's `generate` accepts. Uses a minimal role-tagged
 * concatenation matching the common LLM chat-template
 * convention:
 *
 *     <|system|>
 *     ...system content...
 *     <|user|>
 *     ...user content...
 *     <|assistant|>
 *
 * Real chat templating (Llama / Qwen / Mistral / etc.) is
 * Rust-side (cognition-llm's ChatTemplate impl). Callers who
 * need a specific template should format the prompt
 * themselves and pass it to `generate` directly.
 *
 * @param {Message[]} messages
 * @returns {string}
 */
export function formatMessages(messages) {
    if (!Array.isArray(messages)) {
        throw new Error('formatMessages: messages must be an array');
    }
    let out = '';
    for (const m of messages) {
        if (!m || typeof m.role !== 'string') {
            throw new Error(`formatMessages: invalid message: ${JSON.stringify(m)}`);
        }
        const content = typeof m.content === 'string' ? m.content : String(m.content ?? '');
        out += `<|${m.role}|>\n${content}\n`;
    }
    out += '<|assistant|>\n';
    return out;
}

/**
 * Convenience for the chat shape: format `messages` + call
 * `generate`. Same return shape.
 *
 * @param {Message[]} messages
 * @param {Object} args - Same shape as `generate`
 * @returns {Promise<GenerationResult>}
 */
export async function chat(messages, args) {
    return generate(formatMessages(messages), args);
}

/**
 * Compute an embedding vector for `text` via the WIT
 * `embed(text) -> list<f32>` verb.
 *
 * @param {string} text
 * @param {Object} args - Same shape as `generate`
 * @returns {Promise<Float32Array>}
 */
export async function embed(text, args) {
    requireArgs(args);
    const capability = 'tegmentum:ai/text-generation@0.1.0';
    const ctx = buildCtx(capability, args);
    const witReturn = await args.invoker.invoke('embed', { text }, ctx);
    // WIT delivers list<f32> as either a Float32Array or a
    // plain number[] depending on the codec. Normalize.
    if (witReturn instanceof Float32Array) return witReturn;
    if (Array.isArray(witReturn)) return Float32Array.from(witReturn);
    // Some codecs deliver { vector: [...] }.
    if (witReturn && Array.isArray(witReturn.vector)) return Float32Array.from(witReturn.vector);
    throw new Error(`embed: unexpected wasm return shape: ${JSON.stringify(witReturn).slice(0, 200)}`);
}

// ── helpers ─────────────────────────────────────────────────

function requireArgs(args) {
    if (!args || typeof args !== 'object') {
        throw new Error('generate/embed: args required — pass { cmp, invoker, resolver, options }');
    }
    if (!args.cmp) throw new Error('generate/embed: args.cmp required');
    if (!args.invoker) throw new Error('generate/embed: args.invoker required');
}

function buildCtx(capability, args) {
    return {
        composedWasm: args.cmp?.composedWasm,
        resolver: args.resolver ?? null,
        interface: capability.replace(/@[^@]+$/, ''),
        capability,
        cmp: args.cmp,
        options: args.options ?? {},
    };
}

/**
 * Convert the wrapper's camelCase SamplingOptions into the
 * WIT `sampling-options` record shape (kebab-case option
 * fields). Every field is optional; the WIT records them as
 * `option<T>`.
 */
function normalizeSamplingOptions(o) {
    return {
        'max-tokens': o.maxTokens ?? null,
        temperature: o.temperature ?? null,
        'top-p': o.topP ?? null,
        'top-k': o.topK ?? null,
        seed: o.seed != null ? BigInt(o.seed) : null,
        'stop-sequences': o.stopSequences ?? null,
    };
}

/**
 * Shape the raw `list<event>` return from the WIT `generate`
 * verb into a caller-friendly `GenerationResult`.
 */
function shapeGenerationResult(witReturn) {
    if (!Array.isArray(witReturn)) {
        throw new Error(`generate: expected list<event>, got ${JSON.stringify(witReturn).slice(0, 200)}`);
    }
    const events = [];
    let text = '';
    let finishReason = null;
    for (const raw of witReturn) {
        const ev = shapeEvent(raw);
        events.push(ev);
        if (ev.kind === 'token') text += ev.text;
        if (ev.kind === 'done') finishReason = ev.reason;
    }
    return { text, finishReason, events };
}

function shapeEvent(raw) {
    if (!raw || typeof raw !== 'object') {
        throw new Error(`generate: invalid event: ${JSON.stringify(raw)}`);
    }
    // WIT variant carrier: either `{ tag, val }` or
    // `{ token: ... }` / `{ done: ... }` depending on the codec.
    const tag = raw.tag ?? raw.kind ?? Object.keys(raw)[0];
    const val = raw.val ?? raw[tag];
    switch (tag) {
        case 'token':
            return { kind: 'token', text: typeof val === 'string' ? val : String(val ?? '') };
        case 'done':
            return { kind: 'done', reason: typeof val === 'string' ? val : String(val ?? 'stop-token') };
        case 'error':
            return { kind: 'error', message: typeof val === 'string' ? val : String(val ?? '') };
        default:
            throw new Error(`generate: unknown event tag: ${JSON.stringify(tag)}`);
    }
}
