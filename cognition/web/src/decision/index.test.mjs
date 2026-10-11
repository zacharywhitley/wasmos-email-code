// Smoke test for the DecisionClient wrapper.  Runs
// entirely off a hand-mocked WIT export — no wasm binary
// required, no browser — so `node --test` covers it.
//
// Verifies:
//   - openDecision resolves an ergonomic client from a
//     custom instantiate override
//   - each surface method unwraps the {ok, err} tagged
//     result correctly
//   - errors round-trip through the DecisionError class
//   - Jev alias `noul` returns a NoulResult with `.p`
//   - a missing decision export throws with a helpful
//     message

import test from 'node:test';
import assert from 'node:assert/strict';

import { openDecision, DecisionError, DecisionClient } from './index.js';

const DECISION_EXPORT = 'tegmentum:cognition-decision/decision@0.1.0';

// Build a mock export bag that behaves like the WIT surface.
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
            { id: 'r1', probability: 0.1 },
            { id: 'r2', probability: 0.2 },
            { id: 'r3', probability: 0.3 },
            { id: 'r4', probability: 0.3 },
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
    decide: [
        { key: 'k1', outcome: { tag: 'choose', val: { winner: 'a', distribution: [], confidence: null } } },
    ],
};

async function fakeInstantiate(shape) {
    const exports = makeExports(shape);
    return async () => exports;
}

test('openDecision returns an ergonomic client', async () => {
    const client = await openDecision(null, {
        instantiate: await fakeInstantiate(HAPPY),
    });
    assert.ok(client instanceof DecisionClient);
    assert.equal(client.describe().name, 'cognition:mock/uniform');
});

test('evaluate unwraps ok variant to distribution array', async () => {
    const client = await openDecision(null, { instantiate: await fakeInstantiate(HAPPY) });
    const dist = await client.evaluate(
        { tag: 'text', val: 'ctx' },
        { instructions: 'pick', candidates: [{ id: 'a', description: undefined }] },
    );
    assert.equal(dist.length, 2);
    assert.equal(dist[0].id, 'a');
});

test('choose returns winner + full distribution', async () => {
    const client = await openDecision(null, { instantiate: await fakeInstantiate(HAPPY) });
    const out = await client.choose(
        { tag: 'text', val: 'ctx' },
        { instructions: 'pick', candidates: [{ id: 'a' }, { id: 'b' }] },
    );
    assert.equal(out.winner, 'a');
    assert.equal(out.confidence, 0.6);
});

test('judge exposes pTrue + distribution', async () => {
    const client = await openDecision(null, { instantiate: await fakeInstantiate(HAPPY) });
    const out = await client.judge({ tag: 'text', val: 'ctx' }, 'is p?');
    assert.equal(out.pTrue, 0.82);
});

test('noul returns a NoulResult with .p aliasing pTrue', async () => {
    const client = await openDecision(null, { instantiate: await fakeInstantiate(HAPPY) });
    const out = await client.noul({ tag: 'text', val: 'ctx' }, 'is p?');
    assert.equal(out.p, out.pTrue);
    assert.equal(out.p, 0.82);
});

test('pravda and stat delegate to choose and score', async () => {
    const client = await openDecision(null, { instantiate: await fakeInstantiate(HAPPY) });
    const pravda = await client.pravda(
        { tag: 'text', val: '' },
        { instructions: 'x', candidates: [{ id: 'a' }] },
    );
    const stat = await client.stat({ tag: 'text', val: '' }, 'rate', [
        { id: 'r0', description: 'lo' },
        { id: 'r1', description: 'hi' },
    ]);
    assert.equal(pravda.winner, 'a');
    assert.equal(stat.expectedValue, 2.5);
});

test('err variant throws DecisionError with the correct kind', async () => {
    const exports = {
        [DECISION_EXPORT]: {
            describe: () => HAPPY.capabilities,
            evaluate: () => ({
                tag: 'err',
                val: { tag: 'too-many-candidates', val: [10, 4] },
            }),
            choose: () => ({ tag: 'err', val: { tag: 'timeout' } }),
            score: () => ({ tag: 'err', val: { tag: 'invalid-scale', val: 'only 1 rung' } }),
            judge: () => ({ tag: 'err', val: { tag: 'cancelled' } }),
            decide: () => ({ tag: 'ok', val: [] }),
        },
    };
    const client = await openDecision(null, { instantiate: async () => exports });

    await assert.rejects(
        () =>
            client.evaluate(
                { tag: 'text', val: '' },
                { instructions: 'x', candidates: [{ id: 'a' }] },
            ),
        (err) => {
            assert.ok(err instanceof DecisionError);
            assert.equal(err.kind, 'too-many-candidates');
            assert.deepEqual(err.details, { got: 10, max: 4 });
            return true;
        },
    );

    await assert.rejects(
        () =>
            client.choose(
                { tag: 'text', val: '' },
                { instructions: 'x', candidates: [{ id: 'a' }] },
            ),
        (err) => {
            assert.ok(err instanceof DecisionError);
            assert.equal(err.kind, 'timeout');
            return true;
        },
    );
});

test('missing decision export raises with a diagnostic message', async () => {
    const exports = { 'some:other/thing': {} };
    await assert.rejects(
        () => openDecision(null, { instantiate: async () => exports }),
        /does not export tegmentum:cognition-decision\/decision@0\.1\.0/,
    );
});
