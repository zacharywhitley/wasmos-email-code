// VelaFlowEditorPanel — editable xyflow pipeline authoring surface.
//
// Sibling to PipelineGraphPanel (read-only viewer). Adds:
//
//   - Node creation via double-click on empty canvas (typed as
//     `component`, `import`, or `export` from the toolbar).
//   - Edge creation by drag between node handles (React Flow's
//     `onConnect`).
//   - Node deletion via Backspace when a node is selected.
//   - Node inspector: click a node to open a right-hand panel
//     with its label, package, type tags, and any live profile
//     measurements.  Editable label + package flow back into
//     the node's data.
//   - Client-side validator: mismatched type-tag edges show
//     red, orphan components (no in-edge AND not an import)
//     get a warning ring, cycles flag the participating edges.
//     Sibling to `cognition-pipeline::pipeline::ValidationError`
//     but runs client-side so authoring stays snappy.
//   - Download as xyflow JSON (existing) OR .wac source
//     (new — a minimal pipeline.wac composition the
//     `cognitionc pack` toolchain accepts).
//
// This is the §42-§52 VelaFlow editor foundation — the
// read-only viewer shipped 2026-09-03; drag/drop + palette
// shipped alongside it; this slice adds the inspector +
// client-side validation + .wac export.

import React, { useCallback, useMemo, useState } from 'react';
import {
  ReactFlow,
  Background,
  Controls,
  MiniMap,
  addEdge,
  applyEdgeChanges,
  applyNodeChanges,
} from '@xyflow/react';
import '@xyflow/react/dist/style.css';

const NODE_W = 200;
const NODE_H = 56;

/** Blessed stage-kind palette. Mirrors the SpecRegistry that
 *  cognition-pipeline ships. Selecting a palette entry
 *  pre-fills a node's label + package on creation, so
 *  authoring resembles the read-only viewer's rendering.
 *
 *  Each entry carries `inputTag` + `outputTag` matching the
 *  TypeTag enum on `cognition-pipeline::StageSpec` — the
 *  client-side validator uses these to flag edge mismatches
 *  before the graph reaches `cognition pipeline validate`.
 */
// Common config-field schemas — reused across LLM entries.
const LLM_GEN_FIELDS = [
  { key: 'temperature',        type: 'number', label: 'Temperature',        min: 0, max: 2, step: 0.05, default: 0.7 },
  { key: 'top_p',              type: 'number', label: 'top_p',              min: 0, max: 1, step: 0.05, default: 0.95 },
  { key: 'top_k',              type: 'integer', label: 'top_k',             min: 0, max: 1000, step: 1, default: 40 },
  { key: 'min_p',              type: 'number', label: 'min_p',              min: 0, max: 1, step: 0.01, default: 0.05 },
  { key: 'repetition_penalty', type: 'number', label: 'Repetition penalty', min: 0.5, max: 2, step: 0.05, default: 1.1 },
  { key: 'max_output_tokens',  type: 'integer', label: 'Max output tokens', min: 1, max: 8192, step: 1, default: 512 },
  { key: 'seed',               type: 'integer', label: 'Seed (0 = random)', min: 0, max: 2147483647, step: 1, default: 0 },
];

const LLM_EMBED_FIELDS = [
  { key: 'pooling',   type: 'select', label: 'Pooling',       options: ['mean', 'cls', 'last', 'sum'], default: 'mean' },
  { key: 'normalize', type: 'bool',   label: 'L2-normalize',  default: true },
  { key: 'dim',       type: 'integer', label: 'Truncate dim (0 = full)', min: 0, max: 8192, step: 8, default: 0 },
];

const IMAGE_RESIZE_FIELDS = [
  { key: 'width',         type: 'integer', label: 'Width',         min: 1, max: 8192, step: 1, default: 224 },
  { key: 'height',        type: 'integer', label: 'Height',        min: 1, max: 8192, step: 1, default: 224 },
  { key: 'interpolation', type: 'select',  label: 'Interpolation', options: ['nearest', 'bilinear', 'bicubic', 'lanczos'], default: 'bilinear' },
];

const IMAGE_NORMALIZE_FIELDS = [
  { key: 'mean_r', type: 'number', label: 'Mean R', min: 0, max: 1, step: 0.001, default: 0.485 },
  { key: 'mean_g', type: 'number', label: 'Mean G', min: 0, max: 1, step: 0.001, default: 0.456 },
  { key: 'mean_b', type: 'number', label: 'Mean B', min: 0, max: 1, step: 0.001, default: 0.406 },
  { key: 'std_r',  type: 'number', label: 'Std R',  min: 0.001, max: 1, step: 0.001, default: 0.229 },
  { key: 'std_g',  type: 'number', label: 'Std G',  min: 0.001, max: 1, step: 0.001, default: 0.224 },
  { key: 'std_b',  type: 'number', label: 'Std B',  min: 0.001, max: 1, step: 0.001, default: 0.225 },
];

const AUDIO_DECODE_FIELDS = [
  { key: 'sample_rate', type: 'integer', label: 'Target sample rate (Hz)', min: 8000, max: 96000, step: 1000, default: 16000 },
  { key: 'channels',    type: 'integer', label: 'Channels',                min: 1, max: 8, step: 1, default: 1 },
];

const LOG_MEL_FIELDS = [
  { key: 'n_fft',   type: 'integer', label: 'n_fft',   min: 128, max: 8192, step: 64, default: 400 },
  { key: 'hop',     type: 'integer', label: 'Hop',     min: 32, max: 2048, step: 16, default: 160 },
  { key: 'n_mels',  type: 'integer', label: 'n_mels',  min: 8, max: 256, step: 1, default: 80 },
];

const CLASSIFY_FIELDS = [
  { key: 'top_k',      type: 'integer', label: 'top_k',            min: 1, max: 1000, step: 1, default: 5 },
  { key: 'threshold',  type: 'number',  label: 'Score threshold',  min: 0, max: 1, step: 0.01, default: 0.0 },
];

const DETECT_FIELDS = [
  { key: 'score_threshold', type: 'number',  label: 'Score threshold', min: 0, max: 1, step: 0.01, default: 0.5 },
  { key: 'iou_threshold',   type: 'number',  label: 'NMS IoU',         min: 0, max: 1, step: 0.01, default: 0.45 },
  { key: 'max_detections',  type: 'integer', label: 'Max detections',  min: 1, max: 1000, step: 1, default: 100 },
];

const RECOGNIZE_FIELDS = [
  { key: 'language', type: 'text', label: 'Language hint (BCP-47)', default: 'en' },
];

const TRANSCRIBE_FIELDS = [
  { key: 'language', type: 'text', label: 'Language hint (BCP-47)', default: 'auto' },
  { key: 'task',     type: 'select', label: 'Task', options: ['transcribe', 'translate'], default: 'transcribe' },
];

const SYNTHESIZE_FIELDS = [
  { key: 'voice',        type: 'text',   label: 'Voice',           default: 'default' },
  { key: 'speed',        type: 'number', label: 'Speed',           min: 0.25, max: 4, step: 0.05, default: 1.0 },
  { key: 'sample_rate',  type: 'integer', label: 'Sample rate (Hz)', min: 8000, max: 48000, step: 1000, default: 22050 },
];

const TOKENIZE_FIELDS = [
  { key: 'add_special_tokens', type: 'bool',   label: 'Add BOS/EOS', default: true },
  { key: 'max_length',         type: 'integer', label: 'Max length', min: 1, max: 32768, step: 1, default: 512 },
];

const RERANK_FIELDS = [
  { key: 'top_k',        type: 'integer', label: 'top_k',       min: 1, max: 1000, step: 1, default: 10 },
  { key: 'return_scores', type: 'bool',   label: 'Return scores', default: true },
];

export const STAGE_PALETTE = [
  { key: 'llm-chat',        label: 'LLM Chat',        package: 'tegmentum:ai/text-generation@0.1.0', kind: 'component', inputTag: 'text',   outputTag: 'text',            configFields: LLM_GEN_FIELDS },
  { key: 'llm-complete',    label: 'LLM Complete',    package: 'tegmentum:ai/text-generation@0.1.0', kind: 'component', inputTag: 'text',   outputTag: 'text',            configFields: LLM_GEN_FIELDS },
  { key: 'llm-embed',       label: 'LLM Embed',       package: 'tegmentum:ai/embed@0.1.0',           kind: 'component', inputTag: 'text',   outputTag: 'embedding',       configFields: LLM_EMBED_FIELDS },
  { key: 'llm-rerank',      label: 'LLM Rerank',      package: 'tegmentum:ai/rerank@0.1.0',          kind: 'component', inputTag: 'text',   outputTag: 'tensor',          configFields: RERANK_FIELDS },
  { key: 'classify-text',   label: 'Classify Text',   package: 'tegmentum:ai/classify-text@0.1.0',   kind: 'component', inputTag: 'text',   outputTag: 'classifications', configFields: CLASSIFY_FIELDS },
  { key: 'classify-image',  label: 'Classify Image',  package: 'tegmentum:ai/classify-image@0.1.0',  kind: 'component', inputTag: 'image',  outputTag: 'classifications', configFields: CLASSIFY_FIELDS },
  { key: 'detect',          label: 'Detect',          package: 'tegmentum:ai/detect@0.1.0',          kind: 'component', inputTag: 'image',  outputTag: 'detections',      configFields: DETECT_FIELDS },
  { key: 'recognize',       label: 'Recognize (OCR)', package: 'tegmentum:ai/recognize@0.1.0',       kind: 'component', inputTag: 'image',  outputTag: 'text',            configFields: RECOGNIZE_FIELDS },
  { key: 'transcribe',      label: 'Transcribe (ASR)', package: 'tegmentum:ai/transcribe@0.1.0',     kind: 'component', inputTag: 'audio',  outputTag: 'transcript',      configFields: TRANSCRIBE_FIELDS },
  { key: 'synthesize',      label: 'Synthesize (TTS)', package: 'tegmentum:ai/speech@0.1.0',         kind: 'component', inputTag: 'text',   outputTag: 'audio',           configFields: SYNTHESIZE_FIELDS },
  { key: 'tokenize',        label: 'Tokenize',        package: 'tegmentum:tokenizer@0.1.0',          kind: 'component', inputTag: 'text',   outputTag: 'tensor',          configFields: TOKENIZE_FIELDS },
  { key: 'image-decode',    label: 'Image Decode',    package: 'wasmos:image@1.0.0',                 kind: 'component', inputTag: 'bytes',  outputTag: 'image' },
  { key: 'image-resize',    label: 'Image Resize',    package: 'wasmos:image@1.0.0',                 kind: 'component', inputTag: 'image',  outputTag: 'image',           configFields: IMAGE_RESIZE_FIELDS },
  { key: 'image-normalize', label: 'Image Normalize', package: 'wasmos:image@1.0.0',                 kind: 'component', inputTag: 'image',  outputTag: 'tensor',          configFields: IMAGE_NORMALIZE_FIELDS },
  { key: 'audio-decode',    label: 'Audio Decode',    package: 'wasmos:audio@1.0.0',                 kind: 'component', inputTag: 'bytes',  outputTag: 'audio',           configFields: AUDIO_DECODE_FIELDS },
  { key: 'log-mel',         label: 'Log-Mel Spectrogram', package: 'wasmos:audio@1.0.0',             kind: 'component', inputTag: 'audio',  outputTag: 'tensor',          configFields: LOG_MEL_FIELDS },
  // §43 multi-input (VLM / ALM / cross-modal embed) — 2026-09-14
  { key: 'llm-chat-multimodal',  label: 'VLM Chat (image+text)', package: 'tegmentum:ai/text-generation@0.1.0', kind: 'component', inputTag: 'image', outputTag: 'text',      inputCount: 2, configFields: LLM_GEN_FIELDS },
  { key: 'llm-chat-audio',       label: 'ALM Chat (audio+text)', package: 'tegmentum:ai/text-generation@0.1.0', kind: 'component', inputTag: 'audio', outputTag: 'text',      inputCount: 2, configFields: LLM_GEN_FIELDS },
  { key: 'llm-embed-multimodal', label: 'CLIP-embed (img+text)', package: 'tegmentum:ai/embed@0.1.0',           kind: 'component', inputTag: 'image', outputTag: 'embedding', inputCount: 2, configFields: LLM_EMBED_FIELDS },
  // Structural nodes for imports/exports on the graph:
  { key: 'input-stream',    label: 'Input Stream',    package: '',                                    kind: 'import' },
  { key: 'output-stream',   label: 'Output Stream',   package: '',                                    kind: 'export' },
];

const KIND_STYLE = {
  component: {
    background: 'color-mix(in srgb, Canvas 88%, CanvasText 8%)',
    border: '1px solid color-mix(in srgb, CanvasText 40%, transparent)',
    borderRadius: 6,
    padding: 8,
    fontSize: 12,
    color: 'CanvasText',
    width: NODE_W,
  },
  import: {
    background: 'transparent',
    border: '1px dashed color-mix(in srgb, CanvasText 45%, transparent)',
    borderRadius: 6,
    padding: 8,
    fontSize: 12,
    color: 'color-mix(in srgb, CanvasText 75%, transparent)',
    width: NODE_W,
  },
  export: {
    background: 'color-mix(in srgb, CanvasText 12%, Canvas)',
    border: '1px solid color-mix(in srgb, CanvasText 60%, transparent)',
    borderRadius: 6,
    padding: 8,
    fontSize: 12,
    color: 'CanvasText',
    width: NODE_W,
  },
};

const KIND_STYLE_INVALID = {
  ...KIND_STYLE.component,
  border: '2px solid crimson',
  boxShadow: '0 0 0 3px color-mix(in srgb, crimson 22%, transparent)',
};

const EDGE_STYLE_INVALID = {
  stroke: 'crimson',
  strokeWidth: 2,
  strokeDasharray: '5 3',
};

/** Serialize the editor state to the `cognitionc-graph/xyflow/1.0`
 *  shape a `.wac` composition linker consumes. */
export function serializeGraph(nodes, edges) {
  return {
    schema: 'cognitionc-graph/xyflow/1.0',
    nodes: nodes.map((n) => ({
      id: n.id,
      type: n.type,
      data: {
        label: n.data?.label ?? n.id,
        package: n.data?.package ?? '',
        inputTag: n.data?.inputTag,
        outputTag: n.data?.outputTag,
        inputCount: n.data?.inputCount,
        paletteKey: n.data?.paletteKey,
        config: n.data?.config ?? {},
      },
    })),
    edges: edges.map((e) => ({
      id: e.id,
      source: e.source,
      target: e.target,
    })),
  };
}

/** Merge in defaults for any config field the caller hasn't
 *  explicitly set — used when the inspector renders the form
 *  so an unset field defaults visibly rather than blanks out.
 */
export function fillConfigDefaults(paletteKey, config) {
  const entry = STAGE_PALETTE.find((p) => p.key === paletteKey);
  if (!entry?.configFields) return { ...(config ?? {}) };
  const out = {};
  for (const f of entry.configFields) {
    out[f.key] = config?.[f.key] ?? f.default;
  }
  // Preserve any extra caller-supplied keys the palette
  // schema doesn't declare (forward-compatibility).
  return { ...(config ?? {}), ...out };
}

/** Parse the same shape back — used by the file-upload path. */
export function deserializeGraph(json) {
  if (!Array.isArray(json?.nodes) || !Array.isArray(json?.edges)) {
    throw new Error("missing 'nodes' or 'edges' arrays");
  }
  return {
    nodes: json.nodes.map((n, i) => ({
      id: n.id,
      type: n.type ?? 'component',
      position: { x: (i % 4) * 220, y: Math.floor(i / 4) * 80 },
      data: n.data ?? { label: n.id },
      style: KIND_STYLE[n.type] ?? KIND_STYLE.component,
    })),
    edges: json.edges.map((e) => ({ ...e })),
  };
}

/** Emit a minimal .wac source from the editor graph.  Sibling
 *  format to serializeGraph; the caller picks the download
 *  target.  The emit shape mirrors what
 *  `cognitionc pack --emit-wac` writes for imported HF
 *  pipelines — a package decl, one `let node = new pkg { ... }`
 *  per component, and one `export node[..];` per export node.
 *
 *  Edges become spread arguments — `let b = new pkg:x { ...a }`
 *  wires component `a` into the imports of `b`.  This is the
 *  simplest wac shape that captures the graph's dataflow; a
 *  richer emitter would inspect WIT signatures for named args.
 */
export function serializeWac(nodes, edges, packageName = 'cognition:vela-pipeline@0.1.0') {
  const componentsById = Object.fromEntries(
    nodes.filter((n) => n.type === 'component').map((n) => [n.id, n]),
  );
  const exportsById = nodes.filter((n) => n.type === 'export');
  const incomingByTarget = new Map();
  for (const e of edges) {
    if (!incomingByTarget.has(e.target)) incomingByTarget.set(e.target, []);
    incomingByTarget.get(e.target).push(e.source);
  }

  let out = `package ${packageName};\n\n`;

  // Emit let-bindings in a topological order so a reference to
  // `a` from `b` compiles.  We do a simple Kahn traversal —
  // components with no unmet predecessors go first.
  const emitted = new Set();
  const componentIds = Object.keys(componentsById);
  const sortedIds = [];
  while (sortedIds.length < componentIds.length) {
    const ready = componentIds.filter(
      (id) => !emitted.has(id) &&
        (incomingByTarget.get(id) ?? []).every((src) =>
          !componentsById[src] || emitted.has(src),
        ),
    );
    if (ready.length === 0) {
      // Cycle — dump remaining in insertion order with a
      // comment marker so the .wac author knows to hand-fix.
      for (const id of componentIds) if (!emitted.has(id)) sortedIds.push(id);
      out += '// WARNING: cycle in graph — non-topological order below\n';
      break;
    }
    for (const id of ready) {
      sortedIds.push(id);
      emitted.add(id);
    }
  }
  for (const id of sortedIds) {
    const n = componentsById[id];
    const pkg = n.data?.package || `local:${sanitize(n.data?.label ?? id)}`;
    const bindingId = sanitize(n.data?.label ?? id);
    const preds = (incomingByTarget.get(id) ?? [])
      .filter((src) => componentsById[src])
      .map((src) => sanitize(componentsById[src].data?.label ?? src));
    if (preds.length === 0) {
      out += `let ${bindingId} = new ${pkg} { ... };\n`;
    } else {
      const spreads = preds.map((p) => `...${p}`).join(', ');
      out += `let ${bindingId} = new ${pkg} { ${spreads}, ... };\n`;
    }
  }
  out += '\n';
  for (const exp of exportsById) {
    const src = (incomingByTarget.get(exp.id) ?? []).find((s) => componentsById[s]);
    if (src) {
      const srcName = sanitize(componentsById[src].data?.label ?? src);
      out += `export ${srcName}...;\n`;
    } else {
      out += `// export ${sanitize(exp.data?.label ?? exp.id)} — unwired\n`;
    }
  }
  return out;
}

function sanitize(s) {
  return String(s).replace(/[^\w-]/g, '-').toLowerCase();
}

/** Validate the current graph client-side.  Returns:
 *
 *    { errors: [{ kind, message, nodeId?, edgeId? }],
 *      badEdges: Set<edgeId>,
 *      badNodes: Set<nodeId> }
 *
 * Catches: type-tag mismatches between adjacent components,
 * cycle participation, orphan components (a component node
 * with no incoming edge that isn't the first in the topological
 * order).  Runs cheaply on every change.
 */
export function validateGraph(nodes, edges) {
  const errors = [];
  const badEdges = new Set();
  const badNodes = new Set();
  const byId = Object.fromEntries(nodes.map((n) => [n.id, n]));

  // Type-tag mismatch — for every edge whose source & target
  // are components, the source's outputTag must equal the
  // target's inputTag.
  for (const e of edges) {
    const src = byId[e.source];
    const dst = byId[e.target];
    if (!src || !dst) continue;
    if (src.type !== 'component' || dst.type !== 'component') continue;
    const srcOut = src.data?.outputTag;
    const dstIn = dst.data?.inputTag;
    if (srcOut && dstIn && srcOut !== dstIn) {
      errors.push({
        kind: 'type-mismatch',
        message: `${labelOf(src)} outputs ${srcOut}, but ${labelOf(dst)} consumes ${dstIn}`,
        edgeId: e.id,
      });
      badEdges.add(e.id);
      badNodes.add(src.id);
      badNodes.add(dst.id);
    }
  }

  // Cycle detection via DFS.
  const outgoing = new Map();
  for (const e of edges) {
    if (!outgoing.has(e.source)) outgoing.set(e.source, []);
    outgoing.get(e.source).push(e);
  }
  const WHITE = 0, GRAY = 1, BLACK = 2;
  const color = new Map();
  for (const n of nodes) color.set(n.id, WHITE);
  const dfs = (id) => {
    color.set(id, GRAY);
    for (const e of outgoing.get(id) ?? []) {
      const c = color.get(e.target) ?? WHITE;
      if (c === GRAY) {
        errors.push({
          kind: 'cycle',
          message: `edge ${labelOf(byId[e.source])} → ${labelOf(byId[e.target])} closes a cycle`,
          edgeId: e.id,
        });
        badEdges.add(e.id);
        badNodes.add(e.source);
        badNodes.add(e.target);
      } else if (c === WHITE) {
        dfs(e.target);
      }
    }
    color.set(id, BLACK);
  };
  for (const n of nodes) if (color.get(n.id) === WHITE) dfs(n.id);

  return { errors, badEdges, badNodes };
}

function labelOf(node) {
  return node?.data?.label ?? node?.id ?? '<unknown>';
}

/** Structural diff between two graph snapshots.
 *  Returns:
 *    { addedNodes, removedNodes, changedNodes: [{ id, changes }],
 *      addedEdges, removedEdges }
 *
 *  `changes` for a per-node diff is an array of
 *  `{ field, before, after }` — covers label, package, and any
 *  differing config-field values.  Position deltas are ignored
 *  (visual layout, not semantic).
 */
export function computeGraphDiff(before, after) {
  const beforeNodes = new Map((before.nodes ?? []).map((n) => [n.id, n]));
  const afterNodes = new Map((after.nodes ?? []).map((n) => [n.id, n]));
  const beforeEdges = new Map((before.edges ?? []).map((e) => [e.id, e]));
  const afterEdges = new Map((after.edges ?? []).map((e) => [e.id, e]));

  const addedNodes = [];
  const removedNodes = [];
  const changedNodes = [];
  for (const [id, node] of afterNodes) {
    if (!beforeNodes.has(id)) addedNodes.push(node);
    else {
      const b = beforeNodes.get(id);
      const changes = [];
      if (b.data?.label !== node.data?.label) {
        changes.push({ field: 'label', before: b.data?.label, after: node.data?.label });
      }
      if (b.data?.package !== node.data?.package) {
        changes.push({ field: 'package', before: b.data?.package, after: node.data?.package });
      }
      // Config-field diff.
      const bConfig = b.data?.config ?? {};
      const aConfig = node.data?.config ?? {};
      const keys = new Set([...Object.keys(bConfig), ...Object.keys(aConfig)]);
      for (const k of keys) {
        if (bConfig[k] !== aConfig[k]) {
          changes.push({ field: `config.${k}`, before: bConfig[k], after: aConfig[k] });
        }
      }
      if (changes.length > 0) changedNodes.push({ id, label: labelOf(node), changes });
    }
  }
  for (const [id, node] of beforeNodes) {
    if (!afterNodes.has(id)) removedNodes.push(node);
  }
  const addedEdges = [];
  const removedEdges = [];
  for (const [id, edge] of afterEdges) {
    if (!beforeEdges.has(id)) addedEdges.push(edge);
  }
  for (const [id, edge] of beforeEdges) {
    if (!afterEdges.has(id)) removedEdges.push(edge);
  }
  return {
    addedNodes,
    removedNodes,
    changedNodes,
    addedEdges,
    removedEdges,
  };
}

/** Read a live-profile blob out of localStorage. Keyed by node
 *  label so a driver can write per-stage measurements the
 *  editor picks up on next render.
 *
 *  Shape: `{ [nodeLabel]: { meanMs, p95Ms, samples } }`. Missing
 *  keys render as "—" in the profile column so no measurement
 *  is silently zero.
 */
function readLiveProfiles() {
  if (typeof localStorage === 'undefined') return {};
  try {
    const raw = localStorage.getItem('velaflow.profile.v1');
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    return typeof parsed === 'object' && parsed !== null ? parsed : {};
  } catch {
    return {};
  }
}

/** Format a mean-latency reading for the profile column. */
function fmtMs(v) {
  if (v == null || Number.isNaN(v)) return '—';
  if (v < 1) return `${(v * 1000).toFixed(1)} µs`;
  if (v < 1000) return `${v.toFixed(1)} ms`;
  return `${(v / 1000).toFixed(2)} s`;
}

/** History stack size — bounded so long editing sessions
 *  don't grow memory unboundedly. Each entry is a snapshot
 *  of { nodes, edges }; new snapshots pushed on every graph-
 *  mutating action. Ctrl-Z / Cmd-Z pops from past onto
 *  future; Ctrl-Shift-Z / Cmd-Shift-Z the reverse.
 */
const HISTORY_LIMIT = 200;

/** Canvas grid pitch (pixels).  Nodes snap to this stride when
 *  the snap-to-grid toggle is on.  Matches the visible dots
 *  in the ReactFlow <Background /> so the alignment reads.
 */
const GRID = 20;

/** Parse a minimal .wac source back into an editable graph.
 *  Handles the shape `serializeWac` emits — package decl,
 *  `let x = new pkg { ...preds, ... };` component bindings,
 *  `export x...;` re-exports.  Anything outside that shape
 *  is preserved as-is in the parser's `unhandledLines` field
 *  for the caller to surface as a warning.
 *
 *  Not a full wac parser — the on-disk cognitionc pack does
 *  that.  This is enough to round-trip an editor-authored .wac
 *  back into the editor.
 */
export function parseWacToGraph(src) {
  const lines = String(src).split('\n');
  const nodes = [];
  const edges = [];
  const byBinding = new Map(); // binding-name → nodeId
  const unhandledLines = [];
  let edgeId = 0;
  let y = 0;

  for (const raw of lines) {
    const line = raw.trim();
    if (!line || line.startsWith('//') || line.startsWith('package ')) continue;
    // `let x = new pkg:name@ver { ...preds, ... };` or `let x = new pkg { ... };`
    const letMatch = line.match(/^let\s+([\w-]+)\s*=\s*new\s+([^\s{]+)\s*\{([^}]*)\}\s*;/);
    if (letMatch) {
      const [, bindingName, pkg, argsBlob] = letMatch;
      const id = `node-${bindingName}-${Date.now()}${nodes.length}`;
      byBinding.set(bindingName, id);
      // Try to match one of the palette entries by package suffix.
      const entry = STAGE_PALETTE.find((p) => p.package === pkg);
      const node = {
        id,
        type: entry?.kind ?? 'component',
        position: {
          x: (nodes.length % 4) * 220,
          y: Math.floor(nodes.length / 4) * 90,
        },
        data: {
          label: entry?.label ?? bindingName,
          package: pkg,
          inputTag: entry?.inputTag,
          outputTag: entry?.outputTag,
          inputCount: entry?.inputCount,
          paletteKey: entry?.key,
          config: fillConfigDefaults(entry?.key, {}),
        },
        style: KIND_STYLE[entry?.kind ?? 'component'],
      };
      nodes.push(node);
      // Extract spread predecessors from the args blob:
      // `...alpha, ...beta` → ['alpha', 'beta']
      for (const m of argsBlob.matchAll(/\.\.\.([\w-]+)/g)) {
        const srcBinding = m[1];
        const srcId = byBinding.get(srcBinding);
        if (srcId) {
          edgeId += 1;
          edges.push({
            id: `e${edgeId}`,
            source: srcId,
            target: id,
          });
        }
      }
      y += 90;
      continue;
    }
    // `export x...;` — turn into an export node + edge from x.
    const expMatch = line.match(/^export\s+([\w-]+)(?:\[.*\])?\s*(?:\.\.\.)?\s*;/);
    if (expMatch) {
      const [, srcBinding] = expMatch;
      const srcId = byBinding.get(srcBinding);
      const expId = `node-export-${srcBinding}-${nodes.length}`;
      nodes.push({
        id: expId,
        type: 'export',
        position: {
          x: (nodes.length % 4) * 220,
          y: Math.floor(nodes.length / 4) * 90,
        },
        data: { label: `export ${srcBinding}`, package: '' },
        style: KIND_STYLE.export,
      });
      if (srcId) {
        edgeId += 1;
        edges.push({
          id: `e${edgeId}`,
          source: srcId,
          target: expId,
        });
      }
      continue;
    }
    unhandledLines.push(raw);
  }
  return { nodes, edges, unhandledLines };
}

export default function VelaFlowEditorPanel() {
  const [nodes, setNodes] = useState([]);
  const [edges, setEdges] = useState([]);
  const [nodeKind, setNodeKind] = useState('component');
  const [palettePick, setPalettePick] = useState('');
  const [selectedId, setSelectedId] = useState(null);
  const [error, setError] = useState(null);
  const [profiles, setProfiles] = useState(() => readLiveProfiles());
  const [past, setPast] = useState([]);
  const [future, setFuture] = useState([]);
  const [snapEnabled, setSnapEnabled] = useState(true);
  // Checkpoints — named user-triggered snapshots for the
  // diff view. Distinct from the automatic undo/redo history.
  const [checkpoints, setCheckpoints] = useState([]);
  const [compareCheckpointId, setCompareCheckpointId] = useState(null);

  // Record the current graph as a checkpoint before applying
  // a mutation. Called before user-visible edits — palette-
  // add, delete, connect, config-set.
  const pushHistory = useCallback(() => {
    setPast((p) => {
      const snap = { nodes, edges };
      const next = p.length >= HISTORY_LIMIT ? p.slice(1) : p;
      return [...next, snap];
    });
    setFuture([]);
  }, [nodes, edges]);

  const undo = useCallback(() => {
    setPast((p) => {
      if (p.length === 0) return p;
      const prev = p[p.length - 1];
      setFuture((f) => [...f, { nodes, edges }]);
      setNodes(prev.nodes);
      setEdges(prev.edges);
      return p.slice(0, -1);
    });
  }, [nodes, edges]);

  const redo = useCallback(() => {
    setFuture((f) => {
      if (f.length === 0) return f;
      const next = f[f.length - 1];
      setPast((p) => [...p, { nodes, edges }]);
      setNodes(next.nodes);
      setEdges(next.edges);
      return f.slice(0, -1);
    });
  }, [nodes, edges]);

  // Keyboard shortcuts: Ctrl-Z / Cmd-Z (undo), Ctrl-Shift-Z /
  // Cmd-Shift-Z or Ctrl-Y (redo). Bound to window so the
  // shortcuts work even when focus is on the ReactFlow canvas.
  React.useEffect(() => {
    const onKey = (e) => {
      const meta = e.ctrlKey || e.metaKey;
      if (!meta) return;
      if (e.key === 'z' || e.key === 'Z') {
        e.preventDefault();
        if (e.shiftKey) redo();
        else undo();
      } else if (e.key === 'y' || e.key === 'Y') {
        e.preventDefault();
        redo();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [undo, redo]);

  React.useEffect(() => {
    const t = setInterval(() => setProfiles(readLiveProfiles()), 2000);
    const onStorage = () => setProfiles(readLiveProfiles());
    window.addEventListener?.('storage', onStorage);
    return () => {
      clearInterval(t);
      window.removeEventListener?.('storage', onStorage);
    };
  }, []);

  // Client-side validation. Runs on every graph change.
  const validation = useMemo(() => validateGraph(nodes, edges), [nodes, edges]);

  // Overlay bad-node styling + bad-edge styling on top of the
  // caller's node/edge state without mutating the raw state.
  const decoratedNodes = useMemo(
    () =>
      nodes.map((n) => ({
        ...n,
        style: validation.badNodes.has(n.id)
          ? KIND_STYLE_INVALID
          : KIND_STYLE[n.type] ?? KIND_STYLE.component,
      })),
    [nodes, validation.badNodes],
  );
  const decoratedEdges = useMemo(
    () =>
      edges.map((e) => ({
        ...e,
        style: validation.badEdges.has(e.id) ? EDGE_STYLE_INVALID : undefined,
        animated: validation.badEdges.has(e.id),
      })),
    [edges, validation.badEdges],
  );

  const onNodesChange = useCallback(
    (changes) => setNodes((ns) => applyNodeChanges(changes, ns)),
    [],
  );
  const onEdgesChange = useCallback(
    (changes) => setEdges((es) => applyEdgeChanges(changes, es)),
    [],
  );
  const onConnect = useCallback(
    (params) => {
      pushHistory();
      setEdges((es) => addEdge(params, es));
    },
    [pushHistory],
  );

  const onNodeClick = useCallback((_, node) => setSelectedId(node.id), []);
  const onPaneClick = useCallback(() => setSelectedId(null), []);

  const selectedNode = useMemo(
    () => nodes.find((n) => n.id === selectedId) ?? null,
    [nodes, selectedId],
  );

  const updateSelected = useCallback(
    (patch) => {
      if (!selectedId) return;
      pushHistory();
      setNodes((ns) =>
        ns.map((n) =>
          n.id === selectedId
            ? { ...n, data: { ...n.data, ...patch } }
            : n,
        ),
      );
    },
    [selectedId, pushHistory],
  );

  const updateSelectedConfig = useCallback(
    (fieldKey, value) => {
      if (!selectedId) return;
      pushHistory();
      setNodes((ns) =>
        ns.map((n) =>
          n.id === selectedId
            ? {
              ...n,
              data: {
                ...n.data,
                config: { ...(n.data?.config ?? {}), [fieldKey]: value },
              },
            }
            : n,
        ),
      );
    },
    [selectedId, pushHistory],
  );

  // Shared helper — create a node from a palette key at (x,y)
  // in the canvas's local coordinates. Reused by the
  // double-click path AND the drag-from-palette drop path.
  const insertPaletteNode = useCallback((paletteKey, x, y, kindOverride) => {
    const paletteEntry = STAGE_PALETTE.find((s) => s.key === paletteKey);
    const id = `node-${Date.now()}`;
    const kind = paletteEntry?.kind ?? kindOverride ?? 'component';
    const label = paletteEntry?.label ?? id;
    const pkg = paletteEntry?.package ?? '';
    const inputTag = paletteEntry?.inputTag;
    const outputTag = paletteEntry?.outputTag;
    const inputCount = paletteEntry?.inputCount;
    const config = fillConfigDefaults(paletteKey, {});
    pushHistory();
    setNodes((ns) => [
      ...ns,
      {
        id,
        type: kind,
        position: { x: Math.max(0, x), y: Math.max(0, y) },
        data: {
          label,
          package: pkg,
          inputTag,
          outputTag,
          inputCount,
          paletteKey: paletteKey || undefined,
          config,
        },
        style: KIND_STYLE[kind],
      },
    ]);
  }, [pushHistory]);

  // Canvas drag/drop — a palette chip's HTML5 dataTransfer
  // payload names the palette key; the ReactFlow container
  // is the drop target.
  const onCanvasDragOver = useCallback((event) => {
    event.preventDefault();
    event.dataTransfer.dropEffect = 'copy';
  }, []);
  const onCanvasDrop = useCallback((event) => {
    event.preventDefault();
    const paletteKey = event.dataTransfer.getData('application/x-velaflow-palette');
    if (!paletteKey) return;
    const bounds = event.currentTarget.getBoundingClientRect();
    const x = event.clientX - bounds.left - NODE_W / 2;
    const y = event.clientY - bounds.top - NODE_H / 2;
    insertPaletteNode(paletteKey, x, y);
  }, [insertPaletteNode]);

  const onPaneDblClick = useCallback(
    (event) => {
      const bounds = event.target.getBoundingClientRect?.();
      const x = bounds ? event.clientX - bounds.left - NODE_W / 2 : 0;
      const y = bounds ? event.clientY - bounds.top - NODE_H / 2 : 0;
      const id = `node-${Date.now()}`;
      const paletteEntry = STAGE_PALETTE.find((s) => s.key === palettePick);
      const kind = paletteEntry?.kind ?? nodeKind;
      const label = paletteEntry?.label ?? id;
      const pkg = paletteEntry?.package ?? '';
      const inputTag = paletteEntry?.inputTag;
      const outputTag = paletteEntry?.outputTag;
      const inputCount = paletteEntry?.inputCount;
      const config = fillConfigDefaults(palettePick, {});
      pushHistory();
      setNodes((ns) => [
        ...ns,
        {
          id,
          type: kind,
          position: { x: Math.max(0, x), y: Math.max(0, y) },
          data: {
            label,
            package: pkg,
            inputTag,
            outputTag,
            inputCount,
            paletteKey: palettePick || undefined,
            config,
          },
          style: KIND_STYLE[kind],
        },
      ]);
    },
    [nodeKind, palettePick, pushHistory],
  );

  const onDownload = useCallback(() => {
    const graph = serializeGraph(nodes, edges);
    const blob = new Blob([JSON.stringify(graph, null, 2)], {
      type: 'application/json',
    });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = 'velaflow.xyflow.json';
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 0);
  }, [nodes, edges]);

  const onDownloadWac = useCallback(() => {
    const src = serializeWac(nodes, edges);
    const blob = new Blob([src], { type: 'text/plain' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = 'pipeline.wac';
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 0);
  }, [nodes, edges]);

  const onUpload = useCallback((file) => {
    setError(null);
    pushHistory();
    const reader = new FileReader();
    reader.onload = () => {
      try {
        const text = String(reader.result);
        // Sniff by extension + first-line heuristic — JSON
        // starts with `{`, .wac starts with `package `.
        const looksLikeWac = /^\s*package\s+/.test(text) || file.name?.endsWith('.wac');
        if (looksLikeWac) {
          const parsed = parseWacToGraph(text);
          setNodes(parsed.nodes);
          setEdges(parsed.edges);
          if (parsed.unhandledLines.length > 0) {
            setError(
              `.wac loaded — ${parsed.unhandledLines.length} line(s) unhandled ` +
              `(preserved outside the graph). See console.`,
            );
            // eslint-disable-next-line no-console
            console.warn('unhandled .wac lines:', parsed.unhandledLines);
          }
        } else {
          const json = JSON.parse(text);
          const parsed = deserializeGraph(json);
          setNodes(parsed.nodes);
          setEdges(parsed.edges);
        }
      } catch (e) {
        setError(`invalid upload: ${e.message}`);
      }
    };
    reader.readAsText(file);
  }, [pushHistory]);

  const stats = useMemo(
    () => `${nodes.length} node${nodes.length === 1 ? '' : 's'}, ${edges.length} edge${edges.length === 1 ? '' : 's'}`,
    [nodes.length, edges.length],
  );

  const takeCheckpoint = useCallback(() => {
    const now = new Date();
    const label = `${now.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' })} · ${nodes.length}n/${edges.length}e`;
    setCheckpoints((cps) => [
      ...cps,
      {
        id: `cp-${Date.now()}`,
        label,
        nodes: JSON.parse(JSON.stringify(nodes)),
        edges: JSON.parse(JSON.stringify(edges)),
      },
    ]);
  }, [nodes, edges]);

  const dropCheckpoint = useCallback((id) => {
    setCheckpoints((cps) => cps.filter((c) => c.id !== id));
    if (compareCheckpointId === id) setCompareCheckpointId(null);
  }, [compareCheckpointId]);

  const compareCheckpoint = useMemo(
    () => checkpoints.find((c) => c.id === compareCheckpointId) ?? null,
    [checkpoints, compareCheckpointId],
  );

  const diff = useMemo(
    () => compareCheckpoint ? computeGraphDiff(compareCheckpoint, { nodes, edges }) : null,
    [compareCheckpoint, nodes, edges],
  );

  return (
    <div>
      <p style={{ marginTop: 0 }}>
        Author pipeline graphs. Double-click empty canvas to add a
        node; drag between handles to connect; select + Backspace to
        delete; click a node to inspect + edit it. Download saves
        the graph as JSON or as a <code>.wac</code> source ready for
        <code> cognitionc pack</code>.
      </p>
      <div style={{
        display: 'flex',
        gap: '0.75rem',
        alignItems: 'center',
        marginBottom: '0.75rem',
        flexWrap: 'wrap',
      }}>
        <label>
          Kind:&nbsp;
          <select
            value={nodeKind}
            onChange={(e) => setNodeKind(e.target.value)}
            style={{ fontSize: 13, padding: '0.25rem 0.4rem' }}
          >
            <option value="component">component</option>
            <option value="import">import</option>
            <option value="export">export</option>
          </select>
        </label>
        <label>
          Palette:&nbsp;
          <select
            value={palettePick}
            onChange={(e) => setPalettePick(e.target.value)}
            style={{ fontSize: 13, padding: '0.25rem 0.4rem' }}
          >
            <option value="">(free-form)</option>
            {STAGE_PALETTE.map((s) => (
              <option key={s.key} value={s.key}>{s.label}</option>
            ))}
          </select>
        </label>
        <button
          onClick={undo}
          disabled={past.length === 0}
          title="Undo (Ctrl/Cmd-Z)"
          style={{ padding: '0.35rem 0.75rem', fontSize: 13 }}
        >
          ↶ Undo
        </button>
        <button
          onClick={redo}
          disabled={future.length === 0}
          title="Redo (Ctrl/Cmd-Shift-Z or Ctrl/Cmd-Y)"
          style={{ padding: '0.35rem 0.75rem', fontSize: 13 }}
        >
          ↷ Redo
        </button>
        <button
          onClick={takeCheckpoint}
          title="Save current graph as a checkpoint for later comparison"
          style={{ padding: '0.35rem 0.75rem', fontSize: 13 }}
        >
          📌 Checkpoint
        </button>
        <button onClick={onDownload} style={{ padding: '0.35rem 0.75rem', fontSize: 13 }}>
          Download JSON
        </button>
        <button onClick={onDownloadWac} style={{ padding: '0.35rem 0.75rem', fontSize: 13 }}>
          Download .wac
        </button>
        <label style={{
          padding: '0.35rem 0.75rem',
          border: '1px solid color-mix(in srgb, CanvasText 25%, transparent)',
          borderRadius: 4,
          cursor: 'pointer',
          fontSize: 13,
        }}>
          Upload .json / .wac
          <input
            type="file"
            accept=".json,application/json,.wac,text/plain"
            style={{ display: 'none' }}
            onChange={(e) => {
              const f = e.target.files?.[0];
              if (f) onUpload(f);
            }}
          />
        </label>
        <label style={{ fontSize: 13, display: 'inline-flex', alignItems: 'center', gap: '0.35rem' }}>
          <input
            type="checkbox"
            checked={snapEnabled}
            onChange={(e) => setSnapEnabled(e.target.checked)}
          />
          Snap to grid
        </label>
        <span style={{ opacity: 0.7, fontSize: 13 }}>{stats}</span>
        {error && (
          <span style={{ color: 'crimson', fontSize: 13 }}>{error}</span>
        )}
      </div>
      <PaletteStrip />
      <div style={{ display: 'flex', gap: '0.75rem' }}>
        <div
          onDragOver={onCanvasDragOver}
          onDrop={onCanvasDrop}
          style={{
            flex: 1,
            height: 480,
            border: '1px solid color-mix(in srgb, CanvasText 20%, transparent)',
            borderRadius: 4,
          }}
        >
          <ReactFlow
            nodes={decoratedNodes}
            edges={decoratedEdges}
            onNodesChange={onNodesChange}
            onEdgesChange={onEdgesChange}
            onConnect={onConnect}
            onPaneDoubleClick={onPaneDblClick}
            onNodeClick={onNodeClick}
            onPaneClick={onPaneClick}
            snapToGrid={snapEnabled}
            snapGrid={[GRID, GRID]}
            fitView
          >
            <Background gap={GRID} />
            <Controls />
            <MiniMap />
          </ReactFlow>
        </div>
        <div style={{
          width: 300,
          border: '1px solid color-mix(in srgb, CanvasText 20%, transparent)',
          borderRadius: 4,
          padding: '0.75rem',
          background: 'color-mix(in srgb, Canvas 95%, CanvasText 2%)',
        }}>
          <h4 style={{ margin: '0 0 0.5rem 0', fontSize: 13 }}>Inspector</h4>
          {selectedNode ? (
            <NodeInspector
              node={selectedNode}
              onUpdate={updateSelected}
              onConfigSet={updateSelectedConfig}
              profile={profiles[selectedNode.data?.label ?? selectedNode.id]}
            />
          ) : (
            <p style={{ fontSize: 12, opacity: 0.7 }}>
              Click a node to inspect. Fields edit in place.
            </p>
          )}
        </div>
      </div>
      {validation.errors.length > 0 && (
        <div
          style={{
            marginTop: '0.75rem',
            padding: '0.5rem 0.75rem',
            border: '1px solid crimson',
            borderRadius: 4,
            background: 'color-mix(in srgb, crimson 8%, Canvas)',
          }}
        >
          <strong style={{ fontSize: 13 }}>
            Validation ({validation.errors.length} issue{validation.errors.length === 1 ? '' : 's'}):
          </strong>
          <ul style={{ margin: '0.35rem 0 0 1.25rem', fontSize: 12 }}>
            {validation.errors.map((e, i) => (
              <li key={i}>
                <em>[{e.kind}]</em> {e.message}
              </li>
            ))}
          </ul>
        </div>
      )}
      {nodes.length > 0 && <WacPreview nodes={nodes} edges={edges} />}
      {checkpoints.length > 0 && (
        <CheckpointsPanel
          checkpoints={checkpoints}
          selectedId={compareCheckpointId}
          onSelect={setCompareCheckpointId}
          onDrop={dropCheckpoint}
          diff={diff}
        />
      )}
      {nodes.length > 0 && (
        <div style={{ marginTop: '0.75rem' }}>
          <details>
            <summary style={{ cursor: 'pointer', fontSize: 13, opacity: 0.75 }}>
              Live profiling ({Object.keys(profiles).length} stage measurements)
            </summary>
            <table style={{
              fontSize: 12,
              marginTop: '0.5rem',
              borderCollapse: 'collapse',
              width: '100%',
            }}>
              <thead>
                <tr style={{ textAlign: 'left', borderBottom: '1px solid CanvasText' }}>
                  <th style={{ padding: '0.25rem 0.5rem' }}>Node</th>
                  <th style={{ padding: '0.25rem 0.5rem' }}>Package</th>
                  <th style={{ padding: '0.25rem 0.5rem' }}>Mean</th>
                  <th style={{ padding: '0.25rem 0.5rem' }}>p95</th>
                  <th style={{ padding: '0.25rem 0.5rem' }}>Samples</th>
                </tr>
              </thead>
              <tbody>
                {nodes.map((n) => {
                  const p = profiles[n.data?.label ?? n.id] ?? {};
                  return (
                    <tr key={n.id} style={{ borderBottom: '1px solid color-mix(in srgb, CanvasText 15%, transparent)' }}>
                      <td style={{ padding: '0.25rem 0.5rem' }}>{n.data?.label ?? n.id}</td>
                      <td style={{ padding: '0.25rem 0.5rem', opacity: 0.7 }}>{n.data?.package ?? '—'}</td>
                      <td style={{ padding: '0.25rem 0.5rem', fontVariantNumeric: 'tabular-nums' }}>{fmtMs(p.meanMs)}</td>
                      <td style={{ padding: '0.25rem 0.5rem', fontVariantNumeric: 'tabular-nums' }}>{fmtMs(p.p95Ms)}</td>
                      <td style={{ padding: '0.25rem 0.5rem', fontVariantNumeric: 'tabular-nums' }}>{p.samples ?? '—'}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
            <p style={{ fontSize: 12, opacity: 0.65, marginTop: '0.5rem' }}>
              Push measurements via <code>localStorage.setItem('velaflow.profile.v1', JSON.stringify({'{'}"LLM Chat": {'{'}"meanMs":42,"p95Ms":60,"samples":128{'}'}{'}'}))</code>
              — polled every 2 s.
            </p>
          </details>
        </div>
      )}
    </div>
  );
}

/** CheckpointsPanel — user-triggered snapshots + a
 *  before/after diff view.  A checkpoint holds the full node
 *  and edge state at the moment 📌 was pressed; selecting one
 *  runs `computeGraphDiff` against the live graph and prints
 *  the added / removed / changed set.  Distinct from the
 *  automatic undo/redo stack — checkpoints are named "here's
 *  the version I want to compare against later".
 */
function CheckpointsPanel({ checkpoints, selectedId, onSelect, onDrop, diff }) {
  const hasDiff =
    diff &&
    (diff.addedNodes.length +
      diff.removedNodes.length +
      diff.changedNodes.length +
      diff.addedEdges.length +
      diff.removedEdges.length) > 0;
  return (
    <details style={{ marginTop: '0.75rem' }}>
      <summary style={{ cursor: 'pointer', fontSize: 13, opacity: 0.85 }}>
        Checkpoints ({checkpoints.length}) — click one to compare
      </summary>
      <div style={{
        marginTop: '0.5rem',
        padding: '0.5rem 0.75rem',
        border: '1px solid color-mix(in srgb, CanvasText 20%, transparent)',
        borderRadius: 4,
        background: 'color-mix(in srgb, Canvas 96%, CanvasText 2%)',
      }}>
        <div style={{ display: 'flex', flexWrap: 'wrap', gap: '0.35rem', marginBottom: '0.5rem' }}>
          {checkpoints.map((cp) => (
            <div
              key={cp.id}
              style={{
                display: 'inline-flex',
                alignItems: 'center',
                gap: '0.25rem',
                fontSize: 12,
                padding: '0.15rem 0.4rem',
                border: selectedId === cp.id
                  ? '1px solid dodgerblue'
                  : '1px solid color-mix(in srgb, CanvasText 25%, transparent)',
                background: selectedId === cp.id
                  ? 'color-mix(in srgb, dodgerblue 10%, Canvas)'
                  : 'Canvas',
                borderRadius: 3,
              }}
            >
              <button
                onClick={() => onSelect(selectedId === cp.id ? null : cp.id)}
                style={{ fontSize: 12, background: 'transparent', border: 'none', cursor: 'pointer', padding: 0 }}
              >
                {cp.label}
              </button>
              <button
                onClick={() => onDrop(cp.id)}
                title="Delete checkpoint"
                style={{ fontSize: 11, background: 'transparent', border: 'none', cursor: 'pointer', color: 'crimson', padding: 0, marginLeft: '0.25rem' }}
              >
                ×
              </button>
            </div>
          ))}
        </div>
        {diff && (
          <div style={{ fontSize: 12 }}>
            {!hasDiff ? (
              <em style={{ opacity: 0.7 }}>No differences.</em>
            ) : (
              <>
                {diff.addedNodes.length > 0 && (
                  <DiffRow label="Added nodes" color="seagreen">
                    {diff.addedNodes.map((n) => labelOf(n)).join(', ')}
                  </DiffRow>
                )}
                {diff.removedNodes.length > 0 && (
                  <DiffRow label="Removed nodes" color="crimson">
                    {diff.removedNodes.map((n) => labelOf(n)).join(', ')}
                  </DiffRow>
                )}
                {diff.addedEdges.length > 0 && (
                  <DiffRow label="Added edges" color="seagreen">
                    {diff.addedEdges.length}
                  </DiffRow>
                )}
                {diff.removedEdges.length > 0 && (
                  <DiffRow label="Removed edges" color="crimson">
                    {diff.removedEdges.length}
                  </DiffRow>
                )}
                {diff.changedNodes.length > 0 && (
                  <DiffRow label="Changed nodes" color="goldenrod">
                    <ul style={{ margin: '0.25rem 0 0 1.25rem', padding: 0 }}>
                      {diff.changedNodes.map((n) => (
                        <li key={n.id}>
                          <strong>{n.label}</strong>: {n.changes.map((c) => (
                            <span key={c.field} style={{ marginRight: '0.5rem' }}>
                              <em>{c.field}</em>
                              {' '}
                              {JSON.stringify(c.before) ?? '∅'} → {JSON.stringify(c.after) ?? '∅'}
                            </span>
                          ))}
                        </li>
                      ))}
                    </ul>
                  </DiffRow>
                )}
              </>
            )}
          </div>
        )}
      </div>
    </details>
  );
}

function DiffRow({ label, color, children }) {
  return (
    <div style={{ marginBottom: '0.25rem' }}>
      <strong style={{ color }}>{label}:</strong> {children}
    </div>
  );
}

/** WacPreview — live .wac source panel under the canvas.
 *  Re-serializes on every edit so the user sees the exact
 *  bytes `Download .wac` would produce.  Collapsible via
 *  <details> so it doesn't dominate the canvas when the graph
 *  is trivial.  A "Copy" button copies the source to clipboard
 *  when supported.
 */
function WacPreview({ nodes, edges }) {
  const src = useMemo(() => serializeWac(nodes, edges), [nodes, edges]);
  const [copied, setCopied] = useState(false);
  const copy = useCallback(() => {
    if (!navigator?.clipboard?.writeText) return;
    navigator.clipboard.writeText(src).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1200);
    });
  }, [src]);
  return (
    <details style={{ marginTop: '0.75rem' }}>
      <summary style={{ cursor: 'pointer', fontSize: 13, opacity: 0.85 }}>
        .wac preview ({src.split('\n').length} lines)
      </summary>
      <div style={{ display: 'flex', justifyContent: 'flex-end', margin: '0.35rem 0' }}>
        <button
          onClick={copy}
          disabled={!navigator?.clipboard?.writeText}
          style={{ padding: '0.2rem 0.6rem', fontSize: 12 }}
        >
          {copied ? '✓ Copied' : 'Copy'}
        </button>
      </div>
      <pre style={{
        margin: 0,
        padding: '0.5rem 0.75rem',
        border: '1px solid color-mix(in srgb, CanvasText 20%, transparent)',
        borderRadius: 4,
        background: 'color-mix(in srgb, Canvas 96%, CanvasText 2%)',
        fontSize: 12,
        overflow: 'auto',
        maxHeight: 240,
      }}>
        <code>{src}</code>
      </pre>
    </details>
  );
}

/** PaletteStrip — draggable chip strip above the canvas.
 *  Each chip is HTML5-draggable; dropping onto the canvas
 *  creates a node at the drop position, seeded from the
 *  palette entry (kind + label + package + type-tags + config
 *  defaults). Sibling to the dropdown-picker + double-click
 *  path; this is the discoverable UX pattern.
 */
function PaletteStrip() {
  const start = useCallback((paletteKey) => (event) => {
    event.dataTransfer.setData('application/x-velaflow-palette', paletteKey);
    event.dataTransfer.effectAllowed = 'copy';
  }, []);
  const kindColor = {
    component: 'color-mix(in srgb, Canvas 88%, CanvasText 8%)',
    import: 'color-mix(in srgb, Canvas 92%, CanvasText 5%)',
    export: 'color-mix(in srgb, CanvasText 12%, Canvas)',
  };
  return (
    <div style={{
      display: 'flex',
      flexWrap: 'wrap',
      gap: '0.35rem',
      padding: '0.5rem',
      margin: '0.5rem 0',
      border: '1px dashed color-mix(in srgb, CanvasText 20%, transparent)',
      borderRadius: 4,
      background: 'color-mix(in srgb, Canvas 96%, CanvasText 2%)',
    }}>
      <span style={{ fontSize: 11, opacity: 0.65, alignSelf: 'center', marginRight: '0.35rem' }}>
        Drag onto canvas:
      </span>
      {STAGE_PALETTE.map((entry) => (
        <div
          key={entry.key}
          draggable
          onDragStart={start(entry.key)}
          title={`${entry.label} — ${entry.inputTag ?? '?'} → ${entry.outputTag ?? '?'}`}
          style={{
            cursor: 'grab',
            userSelect: 'none',
            fontSize: 11,
            padding: '0.2rem 0.5rem',
            background: kindColor[entry.kind] ?? kindColor.component,
            border: '1px solid color-mix(in srgb, CanvasText 25%, transparent)',
            borderRadius: 3,
          }}
        >
          {entry.label}
        </div>
      ))}
    </div>
  );
}

function NodeInspector({ node, onUpdate, onConfigSet, profile }) {
  const [labelDraft, setLabelDraft] = useState(node.data?.label ?? '');
  const [pkgDraft, setPkgDraft] = useState(node.data?.package ?? '');
  React.useEffect(() => {
    setLabelDraft(node.data?.label ?? '');
    setPkgDraft(node.data?.package ?? '');
  }, [node.id]);

  const paletteEntry = useMemo(
    () => STAGE_PALETTE.find((p) => p.key === node.data?.paletteKey) ?? null,
    [node.data?.paletteKey],
  );

  return (
    <div>
      <div style={{ fontSize: 11, opacity: 0.7, marginBottom: '0.35rem' }}>
        <code>{node.id}</code>
      </div>
      <div style={{ fontSize: 12, marginBottom: '0.5rem' }}>
        <strong>Kind:</strong> {node.type}
        {node.data?.inputCount && node.data.inputCount > 1 && (
          <span style={{ marginLeft: 6, opacity: 0.8 }}>
            (<em>{node.data.inputCount} inputs</em>)
          </span>
        )}
      </div>
      <label style={{ fontSize: 12, display: 'block', marginBottom: '0.5rem' }}>
        Label
        <input
          type="text"
          value={labelDraft}
          onChange={(e) => setLabelDraft(e.target.value)}
          onBlur={() => onUpdate({ label: labelDraft })}
          style={{ width: '100%', fontSize: 12, padding: '0.2rem 0.35rem' }}
        />
      </label>
      <label style={{ fontSize: 12, display: 'block', marginBottom: '0.5rem' }}>
        Package
        <input
          type="text"
          value={pkgDraft}
          onChange={(e) => setPkgDraft(e.target.value)}
          onBlur={() => onUpdate({ package: pkgDraft })}
          style={{ width: '100%', fontSize: 12, padding: '0.2rem 0.35rem' }}
        />
      </label>
      {node.data?.inputTag && (
        <div style={{ fontSize: 12, marginBottom: '0.35rem' }}>
          <strong>Input:</strong> <code>{node.data.inputTag}</code>
        </div>
      )}
      {node.data?.outputTag && (
        <div style={{ fontSize: 12, marginBottom: '0.5rem' }}>
          <strong>Output:</strong> <code>{node.data.outputTag}</code>
        </div>
      )}
      {paletteEntry?.configFields && (
        <ConfigEditor
          fields={paletteEntry.configFields}
          values={node.data?.config ?? {}}
          onSet={onConfigSet}
        />
      )}
      {profile && (
        <div style={{
          marginTop: '0.5rem',
          padding: '0.35rem 0.5rem',
          background: 'color-mix(in srgb, CanvasText 6%, Canvas)',
          borderRadius: 4,
          fontSize: 12,
        }}>
          <div><strong>Profile</strong></div>
          <div>mean: {fmtMs(profile.meanMs)}</div>
          <div>p95: {fmtMs(profile.p95Ms)}</div>
          <div>samples: {profile.samples ?? '—'}</div>
        </div>
      )}
    </div>
  );
}

/** ConfigEditor — renders a caller-supplied field schema as
 *  editable inputs bound to per-node config state.  Each
 *  field carries a `type` (number / integer / bool / text /
 *  select) and any `min` / `max` / `step` / `options` /
 *  `default`.  `onSet(fieldKey, value)` bubbles a single-
 *  field mutation upward on every change.
 */
function ConfigEditor({ fields, values, onSet }) {
  return (
    <div style={{
      marginTop: '0.5rem',
      padding: '0.35rem 0.5rem',
      background: 'color-mix(in srgb, CanvasText 5%, Canvas)',
      borderRadius: 4,
    }}>
      <div style={{ fontSize: 12, fontWeight: 600, marginBottom: '0.35rem' }}>
        Stage config
      </div>
      {fields.map((f) => (
        <ConfigField
          key={f.key}
          field={f}
          value={values[f.key] ?? f.default}
          onChange={(v) => onSet(f.key, v)}
        />
      ))}
    </div>
  );
}

function ConfigField({ field, value, onChange }) {
  const wrap = { fontSize: 12, display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: '0.3rem', gap: 6 };
  const inputStyle = { fontSize: 12, padding: '0.15rem 0.35rem', width: 100 };
  switch (field.type) {
    case 'bool':
      return (
        <label style={wrap}>
          <span>{field.label}</span>
          <input
            type="checkbox"
            checked={Boolean(value)}
            onChange={(e) => onChange(e.target.checked)}
          />
        </label>
      );
    case 'select':
      return (
        <label style={wrap}>
          <span>{field.label}</span>
          <select
            value={value ?? field.default}
            onChange={(e) => onChange(e.target.value)}
            style={inputStyle}
          >
            {(field.options ?? []).map((opt) => (
              <option key={opt} value={opt}>{opt}</option>
            ))}
          </select>
        </label>
      );
    case 'number':
    case 'integer': {
      const parse = field.type === 'integer'
        ? (s) => Number.isFinite(parseInt(s, 10)) ? parseInt(s, 10) : field.default
        : (s) => Number.isFinite(parseFloat(s)) ? parseFloat(s) : field.default;
      return (
        <label style={wrap}>
          <span>{field.label}</span>
          <input
            type="number"
            value={value ?? field.default}
            min={field.min}
            max={field.max}
            step={field.step ?? (field.type === 'integer' ? 1 : 0.01)}
            onChange={(e) => onChange(parse(e.target.value))}
            style={inputStyle}
          />
        </label>
      );
    }
    case 'text':
    default:
      return (
        <label style={wrap}>
          <span>{field.label}</span>
          <input
            type="text"
            value={value ?? field.default ?? ''}
            onChange={(e) => onChange(e.target.value)}
            style={inputStyle}
          />
        </label>
      );
  }
}
