// Auto-layout helper — assigns x/y positions to nodes so
// xyFlow renders a sensible graph even before the user
// drags nodes. Uses a simple layered-graph algorithm
// (topological rank + within-layer spread) rather than
// depending on dagre — dagre is optional and adds a large
// dep for what's a small graph in practice.

/**
 * Assign `position: {x, y}` to every node based on its
 * topological rank (source→sink). Nodes with no incoming
 * edges land at rank 0; each edge advances the target's
 * rank by max(source.rank + 1, current). Within a rank,
 * nodes spread horizontally at NODE_SPACING intervals.
 *
 * @param {{nodes: any[], edges: any[]}} graph
 * @param {object} [opts]
 * @param {number} [opts.rankSpacing=120] px between rank rows
 * @param {number} [opts.nodeSpacing=200] px between nodes within a rank
 * @returns {{nodes: any[], edges: any[]}}
 */
export function autoLayout(graph, opts = {}) {
    const rankSpacing = opts.rankSpacing ?? 120;
    const nodeSpacing = opts.nodeSpacing ?? 200;

    const ranks = topologicalRanks(graph);
    // Bucket nodes by rank, preserve insertion order within.
    const byRank = new Map();
    for (const n of graph.nodes) {
        const r = ranks.get(n.id) ?? 0;
        if (!byRank.has(r)) byRank.set(r, []);
        byRank.get(r).push(n);
    }
    // Assign positions.
    const positioned = graph.nodes.map((n) => {
        const r = ranks.get(n.id) ?? 0;
        const row = byRank.get(r);
        const col = row.indexOf(n);
        // Center each row horizontally by shifting so mean = 0.
        const rowWidth = (row.length - 1) * nodeSpacing;
        const x = col * nodeSpacing - rowWidth / 2;
        const y = r * rankSpacing;
        return { ...n, position: { x, y } };
    });
    return { ...graph, nodes: positioned };
}

/**
 * Kahn-like topological rank assignment. Handles cycles by
 * breaking them (any not-yet-ranked node gets rank equal to
 * its max-so-far in-neighbor + 1, breaking ties arbitrarily).
 * Isolated nodes get rank 0.
 * @param {{nodes: any[], edges: any[]}} graph
 * @returns {Map<string, number>}
 */
export function topologicalRanks(graph) {
    const ranks = new Map();
    const outEdges = new Map();
    for (const n of graph.nodes) {
        ranks.set(n.id, 0);
        outEdges.set(n.id, []);
    }
    for (const e of graph.edges) {
        if (!outEdges.has(e.source)) outEdges.set(e.source, []);
        outEdges.get(e.source).push(e.target);
    }
    // BFS from every node — a target's rank is max over all
    // sources reaching it. Runs to fixed point.
    let changed = true;
    let iterations = 0;
    const maxIter = graph.nodes.length + 1; // cycle bail
    while (changed && iterations < maxIter) {
        changed = false;
        iterations += 1;
        for (const e of graph.edges) {
            const srcRank = ranks.get(e.source) ?? 0;
            const tgtRank = ranks.get(e.target) ?? 0;
            const newRank = Math.max(tgtRank, srcRank + 1);
            if (newRank !== tgtRank) {
                ranks.set(e.target, newRank);
                changed = true;
            }
        }
    }
    return ranks;
}
