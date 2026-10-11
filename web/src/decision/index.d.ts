// @tegmentum/cognition-decision — TypeScript facade
// mirroring `index.js`.
//
// Re-exports the generated WIT types plus the ergonomic
// `DecisionClient` wrapper.  Callers import from here, not
// from the generated `decision-world.d.ts` directly.

export type {
    State,
    Candidate,
    Question,
    ScoreLevel,
    DistributionEntry,
    Calibration,
    CalibrationMethod,
    ConfidenceMethod,
    Capabilities,
    ChoiceResult,
    ScoreResult,
    JudgeResult,
    DecisionOp,
    DecisionSpec,
    DecisionOutcome,
    DecisionEntry,
    Imports as DecisionImports,
    Exports as DecisionExports,
} from './decision-world.d.ts';

import type {
    State,
    Question,
    ScoreLevel,
    DistributionEntry,
    Capabilities,
    ChoiceResult,
    ScoreResult,
    JudgeResult,
    DecisionSpec,
    DecisionEntry,
    Imports as DecisionImports,
    Exports as DecisionExports,
} from './decision-world.d.ts';

/** JS-native error mirroring `cognition_decision::DecisionError`. */
export class DecisionError extends Error {
    readonly kind:
        | 'invalid-question'
        | 'invalid-candidates'
        | 'too-many-candidates'
        | 'invalid-scale'
        | 'invalid-distribution'
        | 'calibration-failed'
        | 'backend'
        | 'timeout'
        | 'cancelled';
    readonly details?: unknown;
    constructor(kind: DecisionError['kind'], message: string, details?: unknown);
}

/** Jev-idiomatic view of a `JudgeResult` with `.p` alongside `.pTrue`. */
export interface NoulResult extends JudgeResult {
    p: number;
}

/**
 * Ergonomic client for the Cognition Decision Models
 * capability.  Every method resolves with the projected
 * result or throws `DecisionError`.
 */
export class DecisionClient {
    describe(): Capabilities;
    evaluate(state: State, question: Question): Promise<DistributionEntry[]>;
    choose(state: State, question: Question): Promise<ChoiceResult>;
    score(state: State, instructions: string, rungs: ScoreLevel[]): Promise<ScoreResult>;
    judge(state: State, proposition: string): Promise<JudgeResult>;
    decide(state: State, specs: DecisionSpec[]): Promise<DecisionEntry[]>;

    // Jev / System One vocabulary (§33)
    noul(state: State, proposition: string): Promise<NoulResult>;
    pravda(state: State, question: Question): Promise<ChoiceResult>;
    stat(state: State, instructions: string, rungs: ScoreLevel[]): Promise<ScoreResult>;
}

export interface OpenDecisionOptions {
    /**
     * Override the default `instantiate` from
     * `decision-world.mjs`.  Used by tests to inject a
     * mock export bag; production callers omit this.
     */
    instantiate?: (
        module: WebAssembly.Module | Promise<WebAssembly.Module>,
        imports?: DecisionImports,
    ) => Promise<DecisionExports>;

    imports?: DecisionImports;
}

/**
 * Instantiate a decision component and return an
 * ergonomic client.
 */
export function openDecision(
    module: WebAssembly.Module | Promise<WebAssembly.Module>,
    options?: OpenDecisionOptions,
): Promise<DecisionClient>;
