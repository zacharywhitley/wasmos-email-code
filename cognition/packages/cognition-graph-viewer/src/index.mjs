// @tegmentum/cognition-graph-viewer — public entry point.
//
// Slice 1 (this crate) ships the parser + auto-layout
// helpers. The React component that renders via xyFlow's
// <ReactFlow> is a small wrapper the app-side integrates —
// left out here to keep the package peer-dep-lite (no
// runtime deps on react / @xyflow/react).

export { parseGraphJson, applyNodeColors, XYFLOW_SCHEMA_TAG } from './parse.mjs';
export { autoLayout, topologicalRanks } from './layout.mjs';

/**
 * Convenience: fetch + parse + layout in one call. Returns
 * `{ nodes, edges }` ready to hand to a `<ReactFlow>` element.
 *
 * @param {string} url - URL to a cognitionc graph --format xyflow JSON.
 * @param {typeof fetch} [fetchImpl]
 */
export async function loadGraph(url, fetchImpl = globalThis.fetch) {
    const { parseGraphJson, applyNodeColors } = await import('./parse.mjs');
    const { autoLayout } = await import('./layout.mjs');
    const resp = await fetchImpl(url);
    if (!resp.ok) {
        throw new Error(`loadGraph: HTTP ${resp.status} from ${url}`);
    }
    const raw = await resp.text();
    const parsed = parseGraphJson(raw);
    const colored = applyNodeColors(parsed);
    return autoLayout(colored);
}
