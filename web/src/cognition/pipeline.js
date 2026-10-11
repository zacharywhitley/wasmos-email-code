// @tegmentum/cognition — pipeline() facade.
//
// Transformers.js-shaped `pipeline("task", "model")`
// factory that returns a task-specific callable.  Wraps
// the per-capability clients (`openDecision` today; embed
// / classify / etc. follow) behind one entry point.
//
// This is the outer boundary of the Semantic Model
// Framework surface from queue item #10 of
// `docs/spec/cognition-semantic-model-framework.md` §33.
// Kept in `web/src/cognition/` so a future
// `@tegmentum/cognition` npm package can re-export it
// verbatim.
//
// # Design
//
// Two loose registries:
//
// - **tasks** — a per-task adapter that knows how to build
//   the task-specific callable given a live capability
//   client.  Right now covers `choose`, `score`, `judge`
//   over the decision client.  Adding a new task is a
//   handful of lines: pick the capability, pick the
//   projection method, decide the callable's shape.
//
// - **models** — a per-model descriptor that names which
//   wasm to load + how to open it.  Right now the sole
//   entry is `decision-mock` pointing at the default
//   `/decision/decision-guest.wasm` served by the demo
//   shell.  A future `decision-llama` entry would point
//   at the composed `--features real-backend` artifact.
//
// # Contract
//
//   const choose = await pipeline("choose", "decision-mock");
//   const result = await choose({
//     state: { tag: "text", val: "..." },
//     question: { instructions: "...", candidates: [...] },
//   });
//
// The task callable takes ONE options object so a caller
// can pipe named args cleanly (unlike Transformers.js's
// positional style, which we deliberately don't mimic —
// positional gets awkward for `score` / `judge`).

// Kept out of the top-level import: openDecision is only used
// on the alternative path (raw WebAssembly.Module + consumer-
// role bindings).  The primary pipeline path uses transpile-
// role .mjs via defaultLoadExports below.
// eslint-disable-next-line no-unused-vars
import { openDecision as _openDecisionUnused } from '../decision/index.js';

// ── task adapters ───────────────────────────────────────

const TASKS = {
    /**
     * Argmax over an unordered candidate set.
     *
     * Callable shape:
     *   choose({ state, question }) → ChoiceResult
     */
    async choose(capability, _opts) {
        return async ({ state, question }) =>
            capability.choose(state, question);
    },

    /**
     * Expected value over an ordered rung set.
     *
     * Callable shape:
     *   score({ state, instructions, rungs }) → ScoreResult
     */
    async score(capability, _opts) {
        return async ({ state, instructions, rungs }) =>
            capability.score(state, instructions, rungs);
    },

    /**
     * P(true) over a proposition.
     *
     * Callable shape:
     *   judge({ state, proposition }) → JudgeResult
     */
    async judge(capability, _opts) {
        return async ({ state, proposition }) =>
            capability.judge(state, proposition);
    },

    // ── Task-registry preview (B1-B3) ────────────────
    //
    // Each capability below has an in-workspace service
    // client + composed wasm today (EmbedE5RuntimePanel,
    // wasi-nn-image-classify, GlinerRuntimePanel, etc.),
    // but their clients don't yet mount through this
    // pipeline() facade — a service-factory refactor lands
    // per-capability.  The stubs here document the target
    // shape and reserve the task names so a caller sees
    // the intent when they invoke `pipeline("embed", ...)`
    // today.
    //
    // Each stub adapter raises a NotImplementedError-shape
    // exception that points at the follow-up work.  The
    // sibling `catalog()` reports these tasks as known so
    // a UI dropdown surfaces them; the raise happens at
    // callable-build time, not registry time.

    /**
     * Preview: embed text into a fixed-dimensional vector.
     *
     * Target callable shape:
     *   embed({ text, task?, targetDim? }) → { vector: number[] }
     *
     * See EmbedE5RuntimePanel.jsx for the underlying service
     * shape today; the follow-up refactors that service to
     * expose an object matching this pipeline surface.
     */
    async embed(_capability, _opts) {
        throw new Error(
            'pipeline("embed", ...): task registered but not yet wired.  ' +
                'See EmbedE5RuntimePanel.jsx for the current path + follow-up work in ' +
                'docs/spec/cognition-semantic-model-framework.md queue item #10.',
        );
    },

    /**
     * Preview: classify an image into top-k labeled predictions.
     *
     * Target callable shape:
     *   classify({ image, topK? }) → { classifications: [{label, score}] }
     */
    async classify(_capability, _opts) {
        throw new Error(
            'pipeline("classify", ...): task registered but not yet wired.',
        );
    },

    /**
     * Preview: detect named entities in text (zero-shot NER).
     *
     * Target callable shape:
     *   detect({ text, labels }) → { entities: [{label, start, end, text}] }
     */
    async detect(_capability, _opts) {
        throw new Error(
            'pipeline("detect", ...): task registered but not yet wired.',
        );
    },

    /**
     * Preview: transcribe speech to text.
     *
     * Target callable shape:
     *   transcribe({ audio, language? }) → { text, segments? }
     */
    async transcribe(_capability, _opts) {
        throw new Error(
            'pipeline("transcribe", ...): task registered but not yet wired.',
        );
    },

    /**
     * Preview: generate text from a prompt.
     *
     * Target callable shape:
     *   generate({ prompt, maxTokens?, temperature? }) → { text, usage? }
     */
    async generate(_capability, _opts) {
        throw new Error(
            'pipeline("generate", ...): task registered but not yet wired.',
        );
    },
};

// ── model loaders ───────────────────────────────────────

/**
 * Load the export bag from a transpile-role `.mjs` — the
 * wit-js-bindgen `transpile` verb emits a self-instantiating
 * module that embeds every core module as base64.  Its
 * `instantiate(imports)` signature takes an imports bag
 * only, NOT a `WebAssembly.Module`.  Split out so tests
 * can inject a fake `import()` without monkey-patching
 * the platform.
 */
async function defaultLoadExports(mjsUrl, { importFn, imports = {} } = {}) {
    const im = importFn ?? ((u) => import(/* @vite-ignore */ u));
    const mod = await im(mjsUrl);
    if (typeof mod.instantiate !== 'function') {
        throw new Error(
            `${mjsUrl} does not export instantiate() — expected a ` +
                `wit-js-bindgen transpile-role .mjs`,
        );
    }
    return mod.instantiate(imports);
}

const MODELS = {
    'decision-mock': {
        capability: 'decision',
        // Transpile-role `.mjs` produced by
        // scripts/build-decision-guest-for-web.sh.  The
        // .wasm sibling exists too, but consumers route
        // through the .mjs because vanilla
        // `WebAssembly.compile` rejects component-magic
        // wasm files.
        mjs: '/decision/decision-guest.mjs',
    },
    // A future 'decision-llama' entry points at the
    // composed --features real-backend artifact when it's
    // wired into the demo shell.  Same shape.
};

const DECISION_EXPORT = 'tegmentum:cognition-decision/decision@0.1.0';

async function openCapability(modelSpec, opts) {
    switch (modelSpec.capability) {
        case 'decision': {
            // Route directly through the transpile-role
            // instantiate; the ergonomic client wrapper
            // ({DecisionClient}) still applies.
            const exports = await (opts?.loadExports ?? defaultLoadExports)(
                modelSpec.mjs,
                opts,
            );
            const raw = exports[DECISION_EXPORT];
            if (!raw) {
                throw new Error(
                    `component does not export ${DECISION_EXPORT}; ` +
                        `exports=${Object.keys(exports).join(', ')}`,
                );
            }
            // Reuse the DecisionClient wrapper the sibling
            // openDecision() ships — it just needs the raw
            // export object.
            const { DecisionClient } = await import('../decision/index.js');
            return new DecisionClient(raw);
        }
        default:
            throw new Error(
                `unknown capability ${JSON.stringify(modelSpec.capability)}`,
            );
    }
}

// ── public API ──────────────────────────────────────────

/**
 * Build a task-specific callable for the named model.
 *
 * @param {string} task    one of `choose` | `score` | `judge`
 * @param {string} model   one of the keys in [`MODELS`]
 * @param {object} [opts]  advanced overrides — `fetchFn`,
 *   `compileStreaming`, `loadModule`, `imports`.  Mostly
 *   for tests.
 *
 * @returns {Promise<Function>} a task callable; shape
 *   documented next to each task adapter.
 */
export async function pipeline(task, model, opts = {}) {
    const adapter = TASKS[task];
    if (!adapter) {
        throw new Error(
            `unknown task ${JSON.stringify(task)} — ` +
                `known: ${Object.keys(TASKS).join(', ')}`,
        );
    }
    const modelSpec = MODELS[model];
    if (!modelSpec) {
        throw new Error(
            `unknown model ${JSON.stringify(model)} — ` +
                `known: ${Object.keys(MODELS).join(', ')}`,
        );
    }
    const capability = await openCapability(modelSpec, opts);
    return adapter(capability, opts);
}

/**
 * Register a new task.  Returns the previously-registered
 * adapter (or `undefined`) so a test can save + restore
 * the registry.
 *
 * The framework itself calls this at module init time for
 * every built-in task; downstream code registers custom
 * tasks the same way.
 *
 * @param {string} task
 * @param {(capability, opts) => Promise<Function>} adapter
 * @returns {Function | undefined}
 */
export function registerTask(task, adapter) {
    const prev = TASKS[task];
    TASKS[task] = adapter;
    return prev;
}

/**
 * Register a model descriptor.  See [`registerTask`] for
 * the return-value contract.
 *
 * @param {string} model
 * @param {{ capability: string, url: string }} spec
 * @returns {object | undefined}
 */
export function registerModel(model, spec) {
    const prev = MODELS[model];
    MODELS[model] = spec;
    return prev;
}

/**
 * Enumerate the currently-known tasks + models.  Useful
 * for a UI dropdown or a CLI help message.
 */
export function catalog() {
    return {
        tasks: Object.keys(TASKS),
        models: Object.fromEntries(
            Object.entries(MODELS).map(([k, v]) => [k, { ...v }]),
        ),
    };
}
