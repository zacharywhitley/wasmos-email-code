// @tegmentum/cognition-decision — JS client for the
// Cognition Decision Models capability.
//
// Wraps the raw `wit-js-bindgen` output for the
// `tegmentum:cognition-decision@0.1.0#decision` interface
// with an ergonomic surface: promises instead of tagged
// {ok, err} variants, JS-native errors, and the Jev
// vocabulary as thin aliases.
//
// Loading
// -------
// Callers hand in a `WebAssembly.Module` for a composed
// decision component (the default mock guest, or one
// wrapping a real backend such as ggml-webgpu):
//
//     import { instantiate } from './decision-world.mjs';
//     import { openDecision } from './index.js';
//
//     const mod = await WebAssembly.compileStreaming(fetch('/decision.wasm'));
//     const client = await openDecision(mod);
//     const winner = await client.choose(
//         { tag: 'text', val: 'Customer wants a refund on their last order.' },
//         {
//             instructions: 'Which department should handle this?',
//             candidates: [
//                 { id: 'billing', description: 'Refunds, invoices, subscription changes.' },
//                 { id: 'technical', description: 'Bugs, broken features, integration help.' },
//                 { id: 'sales', description: 'New purchases, upgrades, product questions.' },
//             ],
//         },
//     );
//     console.log(winner.winner, winner.distribution);
//
// Design memo: docs/spec/cognition-decision.md (§32 WIT
// slot, §33 Jev compatibility).

/**
 * @typedef {import('./decision-world.d.ts').State} State
 * @typedef {import('./decision-world.d.ts').Candidate} Candidate
 * @typedef {import('./decision-world.d.ts').Question} Question
 * @typedef {import('./decision-world.d.ts').ScoreLevel} ScoreLevel
 * @typedef {import('./decision-world.d.ts').DistributionEntry} DistributionEntry
 * @typedef {import('./decision-world.d.ts').Capabilities} Capabilities
 * @typedef {import('./decision-world.d.ts').ChoiceResult} ChoiceResult
 * @typedef {import('./decision-world.d.ts').ScoreResult} ScoreResult
 * @typedef {import('./decision-world.d.ts').JudgeResult} JudgeResult
 * @typedef {import('./decision-world.d.ts').DecisionSpec} DecisionSpec
 * @typedef {import('./decision-world.d.ts').DecisionEntry} DecisionEntry
 * @typedef {import('./decision-world.d.ts').TegmentumCognitionDecisionDecision} DecisionExport
 */

const DECISION_EXPORT = 'tegmentum:cognition-decision/decision@0.1.0';

/**
 * JS-native error mirroring `cognition_decision::DecisionError`
 * (§21 shared taxonomy).
 */
export class DecisionError extends Error {
    /**
     * @param {string} kind  one of "invalid-question",
     *   "invalid-candidates", "too-many-candidates",
     *   "invalid-scale", "invalid-distribution",
     *   "calibration-failed", "backend", "timeout", "cancelled"
     * @param {string} message
     * @param {unknown} [details]
     */
    constructor(kind, message, details) {
        super(`${kind}: ${message}`);
        this.name = 'DecisionError';
        this.kind = kind;
        this.details = details;
    }
}

// Turn a WIT-shaped `{tag: 'foo', val: ...}` error into a
// JS Error we can throw.  Tags with no `val` (`timeout`,
// `cancelled`) return an empty-message error whose `kind`
// still routes correctly.
function raise(err) {
    switch (err.tag) {
        case 'too-many-candidates': {
            const [got, max] = err.val;
            throw new DecisionError(err.tag, `got=${got} max=${max}`, { got, max });
        }
        case 'timeout':
        case 'cancelled':
            throw new DecisionError(err.tag, err.tag);
        default:
            throw new DecisionError(err.tag, String(err.val ?? ''), err.val);
    }
}

// Unwrap the tagged Result the WIT layer returns.
function unwrap(res) {
    if (res.tag === 'ok') return res.val;
    raise(res.val);
}

/**
 * The ergonomic client surface — what a caller actually
 * uses.  Every method resolves with the projected result
 * or throws [`DecisionError`].
 */
export class DecisionClient {
    /** @param {DecisionExport} raw  the raw WIT-shape export */
    constructor(raw) {
        /** @private */
        this._raw = raw;
    }

    /** @returns {Capabilities} */
    describe() {
        return this._raw.describe();
    }

    /**
     * The canonical primitive — everything else derives
     * from this.  Returns the full distribution over the
     * caller's candidate set (§5).
     * @param {State} state
     * @param {Question} question
     * @returns {Promise<DistributionEntry[]>}
     */
    async evaluate(state, question) {
        return unwrap(this._raw.evaluate(state, question));
    }

    /**
     * @param {State} state
     * @param {Question} question
     * @returns {Promise<ChoiceResult>}
     */
    async choose(state, question) {
        return unwrap(this._raw.choose(state, question));
    }

    /**
     * @param {State} state
     * @param {string} instructions
     * @param {ScoreLevel[]} rungs
     * @returns {Promise<ScoreResult>}
     */
    async score(state, instructions, rungs) {
        return unwrap(this._raw.score(state, instructions, rungs));
    }

    /**
     * @param {State} state
     * @param {string} proposition
     * @returns {Promise<JudgeResult>}
     */
    async judge(state, proposition) {
        return unwrap(this._raw.judge(state, proposition));
    }

    /**
     * Multi-question batch over one shared state (§7).
     * @param {State} state
     * @param {DecisionSpec[]} specs
     * @returns {Promise<DecisionEntry[]>}
     */
    async decide(state, specs) {
        return unwrap(this._raw.decide(state, specs));
    }

    // --- Jev / System One vocabulary (§33) ---------------------

    /** Jev alias for [`judge`] — P(true) over a proposition. */
    async noul(state, proposition) {
        const jr = await this.judge(state, proposition);
        return { ...jr, p: jr.pTrue };
    }

    /** Jev alias for [`choose`]. */
    async pravda(state, question) {
        return this.choose(state, question);
    }

    /** Jev alias for [`score`]. */
    async stat(state, instructions, rungs) {
        return this.score(state, instructions, rungs);
    }
}

/**
 * Instantiate a decision component from a
 * `WebAssembly.Module` (or a promise of one).
 *
 * The composed component must export the
 * `tegmentum:cognition-decision/decision@0.1.0` interface.
 * A guest composed with wasmos-compose against
 * `crates/cognition-decision-guest` satisfies this by
 * construction.
 *
 * @param {WebAssembly.Module | Promise<WebAssembly.Module>} module
 * @param {object} [options]
 * @param {(imports: import('./decision-world.d.ts').Imports) => Promise<import('./decision-world.d.ts').Exports>} [options.instantiate]
 *   Override the default `instantiate` from `decision-world.mjs`.
 *   Used by tests to inject a mock export bag; production callers pass
 *   nothing and get the generated wit-js-bindgen loader.
 * @param {import('./decision-world.d.ts').Imports} [options.imports]
 * @returns {Promise<DecisionClient>}
 */
export async function openDecision(module, options = {}) {
    const instantiate = options.instantiate ?? (await defaultInstantiate());
    const exports = await instantiate(module, options.imports ?? {});
    const raw = exports[DECISION_EXPORT];
    if (!raw) {
        throw new Error(
            `component does not export ${DECISION_EXPORT}; ` +
                `exports=${Object.keys(exports).join(', ')}`,
        );
    }
    return new DecisionClient(raw);
}

async function defaultInstantiate() {
    const mod = await import('./decision-world.mjs');
    return mod.instantiate;
}
