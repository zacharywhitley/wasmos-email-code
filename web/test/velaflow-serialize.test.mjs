// VelaFlowEditorPanel — round-trip serialization tests.
//
// The panel itself is React + xyflow (browser only). This test
// covers the pure `serializeGraph` / `deserializeGraph` helpers
// so a `cognitionc-graph/xyflow/1.0` round-trip is guaranteed by
// CI without booting a browser.

import { test } from 'node:test';
import assert from 'node:assert/strict';

// Panel imports `@xyflow/react` which needs a DOM. Import only
// the pure helpers via a dedicated shim to keep this test
// browser-independent.
const modUrl = new URL('../src/VelaFlowEditorPanel.jsx', import.meta.url);
const src = await (await import('node:fs/promises')).readFile(modUrl, 'utf8');
// Extract `serializeGraph` + `deserializeGraph` bodies as new
// Function() to avoid pulling in React.
const fn = (name) => {
  const m = src.match(
    new RegExp(`export function ${name}\\([^)]*\\)\\s*\\{([\\s\\S]*?)\\n\\}\\n`),
  );
  if (!m) throw new Error(`could not extract ${name}`);
  return m[0];
};
const shim = [
  fn('serializeGraph').replace('export ', ''),
  fn('deserializeGraph').replace('export ', ''),
  // KIND_STYLE is referenced by deserializeGraph — stub with an
  // empty map so the helper stays pure.
  'const KIND_STYLE = {};',
  'return { serializeGraph, deserializeGraph };',
].join('\n');
const { serializeGraph, deserializeGraph } = new Function(shim)();

test('serializeGraph emits schema tag and passes node/edge shape through', () => {
  const nodes = [
    { id: 'a', type: 'component', data: { label: 'A', package: 'foo:bar@1' } },
    { id: 'b', type: 'export', data: { label: 'B' } },
  ];
  const edges = [{ id: 'e1', source: 'a', target: 'b' }];
  const graph = serializeGraph(nodes, edges);
  assert.equal(graph.schema, 'cognitionc-graph/xyflow/1.0');
  assert.equal(graph.nodes.length, 2);
  assert.equal(graph.nodes[0].id, 'a');
  assert.equal(graph.nodes[0].data.package, 'foo:bar@1');
  assert.equal(graph.nodes[1].data.package, '');
  assert.equal(graph.edges[0].source, 'a');
  assert.equal(graph.edges[0].target, 'b');
});

test('deserializeGraph is the round-trip inverse for node identity', () => {
  const before = {
    schema: 'cognitionc-graph/xyflow/1.0',
    nodes: [
      { id: 'n1', type: 'component', data: { label: 'n1', package: 'x' } },
      { id: 'n2', type: 'import', data: { label: 'n2', package: '' } },
    ],
    edges: [{ id: 'e1', source: 'n1', target: 'n2' }],
  };
  const laidOut = deserializeGraph(before);
  const after = serializeGraph(laidOut.nodes, laidOut.edges);
  assert.deepEqual(after, before);
});

test('deserializeGraph rejects invalid input', () => {
  assert.throws(() => deserializeGraph({}), /missing/);
  assert.throws(() => deserializeGraph({ nodes: [] }), /missing/);
  assert.throws(() => deserializeGraph({ edges: [] }), /missing/);
});

test('deserializeGraph auto-positions nodes on a grid', () => {
  const laidOut = deserializeGraph({
    nodes: [
      { id: 'a', type: 'component', data: {} },
      { id: 'b', type: 'component', data: {} },
      { id: 'c', type: 'component', data: {} },
      { id: 'd', type: 'component', data: {} },
      { id: 'e', type: 'component', data: {} },
    ],
    edges: [],
  });
  // Grid = 4 columns wide, 220px stride, then wrap.
  assert.deepEqual(laidOut.nodes[0].position, { x: 0, y: 0 });
  assert.deepEqual(laidOut.nodes[3].position, { x: 660, y: 0 });
  assert.deepEqual(laidOut.nodes[4].position, { x: 0, y: 80 });
});
