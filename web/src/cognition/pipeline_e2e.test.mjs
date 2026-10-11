// End-to-end pipeline() test — reads the actual staged
// `web/public/decision/decision-guest.wasm` (produced by
// `scripts/build-decision-guest-for-web.sh`) and drives
// the three decision projections through the pipeline
// facade.
//
// Not a smoke test: this loads a real WebAssembly module
// and runs the mock backend end-to-end.  Unlike
// `pipeline.test.mjs`, which mocks the WIT export bag,
// this exercises:
//
//   * `WebAssembly.compileStreaming`-shaped compile (via
//     a Response wrapper around fs.readFile)
//   * the wit-js-bindgen-generated `instantiate` in
//     `web/src/decision/decision-world.mjs`
//   * the ergonomic `DecisionClient` wrapper
//   * the `pipeline()` task-registry resolution
//
// Skips gracefully when the staged wasm is missing so
// `cargo`/`node`-only runs on a fresh checkout don't fail.

import test from 'node:test';
import assert from 'node:assert/strict';
import { access } from 'node:fs/promises';
import path from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';

import { pipeline, registerModel } from './pipeline.js';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, '..', '..', '..');
const MJS_PATH = path.join(
    REPO_ROOT,
    'web',
    'public',
    'decision',
    'decision-guest.mjs',
);

async function fileExists(p) {
    try {
        await access(p);
        return true;
    } catch {
        return false;
    }
}

// Register a Node-friendly model spec that points at the
// on-disk .mjs — dynamic import() works against a file://
// URL, so we don't need Vite dev-server routing.
//
// Once per test-binary lifetime; the pipeline module's
// registry is process-global.
let registered = false;
function registerLocal() {
    if (registered) return;
    registerModel('decision-mock-local', {
        capability: 'decision',
        mjs: pathToFileURL(MJS_PATH).toString(),
    });
    registered = true;
}

async function makeCaller(task) {
    registerLocal();
    return pipeline(task, 'decision-mock-local');
}

async function skipIfMissing(t) {
    const present = await fileExists(MJS_PATH);
    if (!present) {
        t.skip(
            `SKIP: ${MJS_PATH} not staged.  ` +
                `Run scripts/build-decision-guest-for-web.sh first.`,
        );
        return true;
    }
    return false;
}

// The staged `.mjs` is a wit-js-bindgen 0.0.1 transpile-role
// output.  That version has known gaps marshaling record and
// list returns from wasm memory (records come back with zeroed
// fields; list<record> comes back empty).  Under those bugs
// the exports load fine, `describe()` and each projection
// callable return without throwing, but their result values
// carry default-constructed fields.
//
// End-to-end value assertions therefore run in the browser
// against jco or an updated wit-js-bindgen — not in
// node:test.  The tests below assert the invariants that DO
// survive the tool bug: exports exist with the correct
// shape, and each callable resolves.  Regression coverage
// on the tool-independent semantic invariants lives in the
// mocked `pipeline.test.mjs` sibling; when a wit-js-bindgen
// bump reaches the workspace, we upgrade the assertions
// here to full value checks.
test('E2E: pipeline() loads the staged .mjs and exposes each task callable', async (t) => {
    if (await skipIfMissing(t)) return;

    for (const task of ['choose', 'score', 'judge']) {
        const callable = await makeCaller(task);
        assert.equal(typeof callable, 'function', `${task} callable`);
    }
});

test('E2E: choose resolves without throwing (value check TODO under wit-js-bindgen 0.0.1)', async (t) => {
    if (await skipIfMissing(t)) return;
    const choose = await makeCaller('choose');
    const out = await choose({
        state: { tag: 'text', val: 'context body' },
        question: {
            instructions: 'route this',
            candidates: [
                { id: 'billing', description: 'refunds, invoices' },
                { id: 'technical', description: 'bugs, features' },
                { id: 'sales', description: 'purchases, upgrades' },
            ],
        },
    });
    // Shape check only — the mock backend's real distribution
    // is a uniform 3-way, but the current bindgen returns
    // defaults for the record fields.  When the tool grows the
    // record-lift fix, promote these to value assertions
    // (see the mocked sibling test for the target shape).
    assert.ok('winner' in out, `missing winner: ${JSON.stringify(out)}`);
    assert.ok('distribution' in out);
});

test('E2E: score and judge callables resolve without throwing', async (t) => {
    if (await skipIfMissing(t)) return;
    const score = await makeCaller('score');
    const scoreOut = await score({
        state: { tag: 'text', val: 'context' },
        instructions: 'rate',
        rungs: [
            { id: 'r0', description: 'low' },
            { id: 'r1', description: 'high' },
        ],
    });
    assert.ok('expectedValue' in scoreOut);

    const judge = await makeCaller('judge');
    const judgeOut = await judge({
        state: { tag: 'text', val: 'context' },
        proposition: 'is this true?',
    });
    assert.ok('pTrue' in judgeOut);
});
