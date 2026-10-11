# @tegmentum/cognition-graph-viewer

Parser + auto-layout for `cognitionc graph --format xyflow` JSON. Renders a wac composition graph via xyFlow / ReactFlow.

## Usage

```js
import { loadGraph } from '@tegmentum/cognition-graph-viewer';
import { ReactFlow } from '@xyflow/react';

const graph = await loadGraph('/graph.json');

<ReactFlow nodes={graph.nodes} edges={graph.edges} />;
```

## What ships

| Export | Purpose |
|---|---|
| `parseGraphJson(input)` | Validates the `cognitionc-graph/xyflow/1.0` schema tag + shape. |
| `applyNodeColors(graph)` | Adds `data._color` per node type (component=indigo, import=green, export=amber). |
| `autoLayout(graph)` | Assigns `position: {x, y}` via topological rank. Simple layered layout — no dagre dep. |
| `topologicalRanks(graph)` | Rank each node source→sink; handles diamonds + cycles. |
| `loadGraph(url)` | Fetch + parse + color + layout in one call. |

## React integration

The React component wrapping xyFlow's `<ReactFlow>` lives with the app that renders — this package is peer-dep-lite (react + @xyflow/react are optional peers). A minimal wrapper:

```jsx
import { useEffect, useState } from 'react';
import { ReactFlow, Background, Controls } from '@xyflow/react';
import '@xyflow/react/dist/style.css';
import { loadGraph } from '@tegmentum/cognition-graph-viewer';

export function GraphViewer({ url }) {
    const [graph, setGraph] = useState(null);
    useEffect(() => { loadGraph(url).then(setGraph); }, [url]);
    if (!graph) return 'loading…';
    return (
        <ReactFlow nodes={graph.nodes} edges={graph.edges} fitView>
            <Background />
            <Controls />
        </ReactFlow>
    );
}
```

## Slice status

Slice 1 (this) — parser, layout, color helpers. Slice 2 — bundled React component + dagre integration for prettier layouts of large graphs. Framework queue #770.

## License

MIT OR Apache-2.0.
