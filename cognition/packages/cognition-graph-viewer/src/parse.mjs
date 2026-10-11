// Parse cognitionc's `graph --format xyflow` JSON output.
// Validates the schema tag + shape; returns a normalized
// { nodes, edges } payload xyFlow's <ReactFlow> component
// can render directly.
//
// The Rust-side emit lives at
// crates/cognitionc/src/graph.rs (see #758 + #770). Schema
// marker on the JSON is `cognitionc-graph/xyflow/1.0`.

/**
 * Schema tag that xyflow-format cognitionc output MUST carry.
 * A cross-version mismatch here means the JS-side reader is
 * older than what the Rust emitter is writing.
 */
export const XYFLOW_SCHEMA_TAG = 'cognitionc-graph/xyflow/1.0';

/**
 * Parse + validate a graph JSON payload.
 *
 * @param {string | object} input - Raw JSON string or already-parsed object.
 * @returns {{nodes: Node[], edges: Edge[], schema: string}}
 * @throws {Error} on malformed shape or schema mismatch
 */
export function parseGraphJson(input) {
    const raw =
        typeof input === 'string' ? JSON.parse(input) : input;
    if (!raw || typeof raw !== 'object') {
        throw new Error('parseGraphJson: input is not a JSON object');
    }
    if (raw.schema !== XYFLOW_SCHEMA_TAG) {
        throw new Error(
            `parseGraphJson: schema mismatch — expected ${JSON.stringify(XYFLOW_SCHEMA_TAG)}, got ${JSON.stringify(raw.schema)}. ` +
                `The cognitionc emitter and this reader are out of step; upgrade one.`,
        );
    }
    if (!Array.isArray(raw.nodes)) {
        throw new Error('parseGraphJson: missing or invalid `nodes` array');
    }
    if (!Array.isArray(raw.edges)) {
        throw new Error('parseGraphJson: missing or invalid `edges` array');
    }
    // Normalize: every node needs at minimum id + type + data;
    // edges need id + source + target.
    for (const n of raw.nodes) {
        if (!n.id || !n.type || !n.data) {
            throw new Error(
                `parseGraphJson: malformed node ${JSON.stringify(n)}`,
            );
        }
    }
    for (const e of raw.edges) {
        if (!e.id || !e.source || !e.target) {
            throw new Error(
                `parseGraphJson: malformed edge ${JSON.stringify(e)}`,
            );
        }
    }
    return raw;
}

/**
 * Enrich each node with a display color based on its type.
 * Optional; xyFlow can render without this.
 * @param {{nodes: any[]}} graph
 */
export function applyNodeColors(graph) {
    const colors = {
        component: '#4f46e5', // indigo
        import: '#059669', // green
        export: '#d97706', // amber
    };
    return {
        ...graph,
        nodes: graph.nodes.map((n) => ({
            ...n,
            data: {
                ...n.data,
                _color: colors[n.type] ?? '#6b7280', // gray fallback
            },
        })),
    };
}

/**
 * @typedef {object} Node
 * @property {string} id
 * @property {string} type
 * @property {{label: string, package?: string}} data
 */

/**
 * @typedef {object} Edge
 * @property {string} id
 * @property {string} source
 * @property {string} target
 * @property {string} [label]
 */
