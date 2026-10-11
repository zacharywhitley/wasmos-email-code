import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    parseGraphJson,
    applyNodeColors,
    XYFLOW_SCHEMA_TAG,
} from '../src/parse.mjs';
import { autoLayout, topologicalRanks } from '../src/layout.mjs';

// The shape cognitionc emits for the piper CMP.
const PIPER_GRAPH = {
    nodes: [
        {
            id: 'piper',
            type: 'component',
            data: { label: 'piper', package: 'root:component' },
        },
        {
            id: 'export:piper',
            type: 'export',
            data: { label: 'export piper' },
        },
    ],
    edges: [{ id: 'e1', source: 'piper', target: 'export:piper' }],
    schema: XYFLOW_SCHEMA_TAG,
};

test('parseGraphJson accepts a well-formed payload', () => {
    const g = parseGraphJson(PIPER_GRAPH);
    assert.equal(g.nodes.length, 2);
    assert.equal(g.edges.length, 1);
});

test('parseGraphJson accepts JSON string too', () => {
    const g = parseGraphJson(JSON.stringify(PIPER_GRAPH));
    assert.equal(g.nodes.length, 2);
});

test('parseGraphJson rejects wrong schema tag', () => {
    const bad = { ...PIPER_GRAPH, schema: 'nonsense/2.0' };
    assert.throws(() => parseGraphJson(bad), /schema mismatch/);
});

test('parseGraphJson rejects missing nodes array', () => {
    assert.throws(
        () => parseGraphJson({ schema: XYFLOW_SCHEMA_TAG, edges: [] }),
        /missing or invalid `nodes`/,
    );
});

test('parseGraphJson rejects malformed nodes', () => {
    const bad = { ...PIPER_GRAPH, nodes: [{ id: 'x' }] };
    assert.throws(() => parseGraphJson(bad), /malformed node/);
});

test('applyNodeColors adds a color per type', () => {
    const g = applyNodeColors(PIPER_GRAPH);
    assert.equal(g.nodes[0].data._color, '#4f46e5'); // component=indigo
    assert.equal(g.nodes[1].data._color, '#d97706'); // export=amber
});

test('topologicalRanks assigns 0 to sources + 1 to sinks', () => {
    const ranks = topologicalRanks(PIPER_GRAPH);
    assert.equal(ranks.get('piper'), 0);
    assert.equal(ranks.get('export:piper'), 1);
});

test('autoLayout assigns positions with rank * rankSpacing on y', () => {
    const g = autoLayout(PIPER_GRAPH);
    assert.equal(g.nodes[0].position.y, 0);
    assert.equal(g.nodes[1].position.y, 120);
});

test('autoLayout on a diamond gives correct ranks', () => {
    // a → b, a → c, b → d, c → d
    const diamond = {
        schema: XYFLOW_SCHEMA_TAG,
        nodes: [
            { id: 'a', type: 'component', data: { label: 'a' } },
            { id: 'b', type: 'component', data: { label: 'b' } },
            { id: 'c', type: 'component', data: { label: 'c' } },
            { id: 'd', type: 'component', data: { label: 'd' } },
        ],
        edges: [
            { id: 'e1', source: 'a', target: 'b' },
            { id: 'e2', source: 'a', target: 'c' },
            { id: 'e3', source: 'b', target: 'd' },
            { id: 'e4', source: 'c', target: 'd' },
        ],
    };
    const ranks = topologicalRanks(diamond);
    assert.equal(ranks.get('a'), 0);
    assert.equal(ranks.get('b'), 1);
    assert.equal(ranks.get('c'), 1);
    assert.equal(ranks.get('d'), 2);
});
