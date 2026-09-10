// Trace file loading + saving (spec §30-32).
//
// A saved trace is streamable and self-describing. On-disk shape:
//
//   {
//     "schema_version": 1,
//     "computation_id": "…",
//     "vertex_count": <int>,
//     "worker_count": <int>,
//     "total_duration_ns": <int>,
//     "events": [ <envelope>, … ]
//   }
//
// The event array is sorted by (monotonic_ns, worker_sequence) so
// consumers can process linearly. `loadTrace` also normalises
// (parses, validates, sorts) so a hand-edited file that violates
// ordering can still be replayed.

import { SCHEMA_VERSION } from "./schema.mjs";

/**
 * Load a trace from a URL (fetch) or from a File/Blob (drag-drop).
 * Returns the same shape as `buildMutationWaveTrace()`:
 *   { events, totalDurationNs, computationId, vertexCount, workerCount }
 */
export async function loadTraceFromUrl(url) {
    const res = await fetch(url);
    if (!res.ok) {
        throw new Error(
            `trace fetch failed: ${res.status} ${res.statusText} for ${url}`,
        );
    }
    const body = await res.json();
    return normalizeTrace(body, url);
}

/**
 * Read a File (drag-drop) into memory and parse as trace JSON.
 */
export async function loadTraceFromFile(file) {
    const text = await file.text();
    const body = JSON.parse(text);
    return normalizeTrace(body, file.name);
}

/**
 * Ensure the loaded object is a valid trace. Sorts events, computes
 * missing metadata (vertex_count, total_duration_ns) if absent.
 */
export function normalizeTrace(body, sourceLabel = "?") {
    if (!body || typeof body !== "object") {
        throw new Error(`trace ${sourceLabel}: not an object`);
    }
    if (body.schema_version !== undefined && body.schema_version !== SCHEMA_VERSION) {
        throw new Error(
            `trace ${sourceLabel}: schema_version ${body.schema_version} != ${SCHEMA_VERSION}`,
        );
    }
    if (!Array.isArray(body.events)) {
        throw new Error(`trace ${sourceLabel}: missing events array`);
    }
    const events = body.events.slice().sort((a, b) => {
        if (a.monotonic_ns !== b.monotonic_ns) {
            return a.monotonic_ns - b.monotonic_ns;
        }
        return a.worker_sequence - b.worker_sequence;
    });

    let vertexCount = body.vertex_count;
    if (typeof vertexCount !== "number") {
        const ids = new Set();
        for (const e of events) {
            if (e.payload && e.payload.kind === "vertex_declared") {
                ids.add(e.payload.vertex_id);
            }
        }
        vertexCount = ids.size;
    }

    let workerCount = body.worker_count;
    if (typeof workerCount !== "number") {
        const workers = new Set();
        for (const e of events) workers.add(e.worker_id);
        workerCount = workers.size;
    }

    let totalDurationNs = body.total_duration_ns;
    if (typeof totalDurationNs !== "number") {
        const last = events[events.length - 1];
        totalDurationNs = (last ? last.monotonic_ns : 0) + 200_000_000; // +200 ms tail
    }

    const computationId = body.computation_id ||
        (events[0] && events[0].computation_id) ||
        "unnamed";

    return {
        events,
        totalDurationNs,
        computationId,
        vertexCount,
        workerCount,
        source: sourceLabel,
    };
}

/**
 * Serialise a normalized trace back to JSON text — used by the
 * "Save as .json" button so the current fixture can be captured
 * for regression reproduction (spec §32).
 */
export function serializeTrace(trace) {
    return JSON.stringify(
        {
            schema_version: SCHEMA_VERSION,
            computation_id: trace.computationId,
            vertex_count: trace.vertexCount,
            worker_count: trace.workerCount,
            total_duration_ns: trace.totalDurationNs,
            events: trace.events,
        },
        null,
        2,
    );
}

/**
 * Trigger a browser download of the given text as a .json file.
 */
export function downloadJson(filename, text) {
    const blob = new Blob([text], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = filename;
    document.body.appendChild(a);
    a.click();
    setTimeout(() => {
        URL.revokeObjectURL(url);
        a.remove();
    }, 0);
}
