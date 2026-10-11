// Smoke tests for the `pipeline("task", "model")` facade.
//
// Runs entirely against injected loaders + a mocked WIT
// export bag — no wasm binary needed, no browser.  The
// facade's real value is that this test would still pass
// if we swap in a real decision-guest wasm underneath;
// the callable shape is the contract.

import test from 'node:test';
import assert from 'node:assert/strict';

import { pipeline, catalog, registerTask, registerModel } from './pipeline.js';

const DECISION_EXPORT = 'tegmentum:cognition-decision/decision@0.1.0';

// Mock WIT export bag that responds with fixed data —
// same helper the sibling `../decision/index.test.mjs`
// uses.
function makeExports(shape) {
    return {
        [DECISION_EXPORT]: {
            describe: () => shape.capabilities,
            evaluate: () => ({ tag: 'ok', val: shape.evaluate }),
            choose: () => ({ tag: 'ok', val: shape.choose }),
            score: () => ({ tag: 'ok', val: shape.score }),
            judge: () => ({ tag: 'ok', val: shape.judge }),
            decide: () => ({ tag: 'ok', val: shape.decide }),
        },
    };
}

const HAPPY = {
    capabilities: {
        id: 'mock',
        name: 'cognition:mock/uniform',
        maxCandidates: 4,
        supportsJudgeNative: false,
        calibration: { tag: 'none' },
        calibrationMethod: 'none',
        confidenceMethod: 'entropy',
    },
    evaluate: [
        { id: 'a', probability: 0.6 },
        { id: 'b', probability: 0.4 },
    ],
    choose: {
        winner: 'a',
        distribution: [
            { id: 'a', probability: 0.6 },
            { id: 'b', probability: 0.4 },
        ],
        confidence: 0.6,
    },
    score: {
        expectedValue: 2.5,
        distribution: [
            { id: 'r0', probability: 0.1 },
            { id: 'r1', probability: 0.2 },
            { id: 'r2', probability: 0.4 },
            { id: 'r3', probability: 0.2 },
            { id: 'r4', probability: 0.1 },
        ],
        confidence: undefined,
    },
    judge: {
        pTrue: 0.82,
        distribution: [
            { id: 'false', probability: 0.18 },
            { id: 'true', probability: 0.82 },
        ],
        confidence: 0.82,
    },
    decide: [],
};

/**
 * Build injectable opts that skip the actual dynamic
 * import — the pipeline's `loadExports` seam takes a URL
 * and returns the export bag, so we just short-circuit it
 * to hand back the mocked bag directly.
 */
function fakeOpts() {
    const exports = makeExports(HAPPY);
    return {
        loadExports: async () => exports,
    };
}

test('choose pipeline returns a callable producing ChoiceResult', async () => {
    const choose = await pipeline('choose', 'decision-mock', fakeOpts());
    assert.equal(typeof choose, 'function');
    const out = await choose({
        state: { tag: 'text', val: 'context' },
        question: {
            instructions: 'pick one',
            candidates: [{ id: 'a' }, { id: 'b' }],
        },
    });
    assert.equal(out.winner, 'a');
    assert.equal(out.distribution.length, 2);
});

test('score pipeline returns expected value + distribution', async () => {
    const score = await pipeline('score', 'decision-mock', fakeOpts());
    const out = await score({
        state: { tag: 'text', val: 'context' },
        instructions: 'rate 0..4',
        rungs: [
            { id: 'r0', description: 'lowest' },
            { id: 'r1', description: 'low' },
            { id: 'r2', description: 'mid' },
            { id: 'r3', description: 'high' },
            { id: 'r4', description: 'highest' },
        ],
    });
    assert.equal(out.expectedValue, 2.5);
    assert.equal(out.distribution.length, 5);
});

test('judge pipeline returns pTrue', async () => {
    const judge = await pipeline('judge', 'decision-mock', fakeOpts());
    const out = await judge({
        state: { tag: 'text', val: 'context' },
        proposition: 'is x true?',
    });
    assert.equal(out.pTrue, 0.82);
});

test('unknown task rejects with a helpful message', async () => {
    await assert.rejects(
        () => pipeline('sing', 'decision-mock', fakeOpts()),
        (e) => e.message.includes('unknown task') && e.message.includes('sing'),
    );
});

test('unknown model rejects with a helpful message', async () => {
    await assert.rejects(
        () => pipeline('choose', 'no-such-model', fakeOpts()),
        (e) => e.message.includes('unknown model') && e.message.includes('no-such-model'),
    );
});

test('catalog lists the built-in tasks + models', () => {
    const cat = catalog();
    assert.ok(cat.tasks.includes('choose'));
    assert.ok(cat.tasks.includes('score'));
    assert.ok(cat.tasks.includes('judge'));
    assert.ok('decision-mock' in cat.models);
    // Model spec shape.
    assert.equal(cat.models['decision-mock'].capability, 'decision');
});

test('preview tasks (embed/classify/detect/transcribe/generate) are registered and raise on build', async () => {
    // Every preview task is in the catalog…
    const cat = catalog();
    for (const t of ['embed', 'classify', 'detect', 'transcribe', 'generate']) {
        assert.ok(cat.tasks.includes(t), `missing ${t} in catalog`);
    }
    // …but building a callable for one raises a helpful message.
    // Use the decision-mock model just so pipeline() has a model
    // to look up; the raise fires from the task adapter before
    // any capability is opened.
    await assert.rejects(
        () => pipeline('embed', 'decision-mock', fakeOpts()),
        (e) =>
            e.message.includes('embed') &&
            e.message.includes('registered but not yet wired'),
    );
});

test('registerTask and registerModel are additive', async () => {
    // Register a bogus new task that always returns 42.
    const prevTask = registerTask('always42', async () => async () => 42);
    assert.equal(prevTask, undefined);

    // Register a duplicate task — should return the previous adapter.
    const prevAgain = registerTask('always42', async () => async () => 43);
    assert.equal(typeof prevAgain, 'function');

    // Register a new model that lives at a fake URL.
    const prevModel = registerModel('fake-model', {
        capability: 'decision',
        url: '/fake/decision.wasm',
    });
    assert.equal(prevModel, undefined);

    const c = catalog();
    assert.ok(c.tasks.includes('always42'));
    assert.ok('fake-model' in c.models);
});
