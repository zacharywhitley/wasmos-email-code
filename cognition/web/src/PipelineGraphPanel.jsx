// PipelineGraphPanel — renders a wac-composition graph as xyFlow.
//
// Source data: JSON emitted by `cognitionc graph <cmp-src>
// --format xyflow`, schema-tagged `cognitionc-graph/xyflow/1.0`
// (see xet-wasm/crates/cognitionc/src/graph.rs).
//
// Slice-2 of framework §81 ("Graph Visualization"): the emit
// side shipped in cognitionc 2026-09-01; this is the JS viewer
// that consumes it. Positions aren't in the JSON — we run a
// dagre auto-layout pass before render.
//
// CMP overlays (2026-09-15) — additive fields on the same
// schema, optional and independently useful:
//
//   node.data.cmp = {
//     capabilities:    ["wasi:filesystem", …]  // strings
//     artifact_digest: "sha256:…"              // string
//     metadata:        { key: value, … }       // free-form
//   }
//   edge.cmp = {
//     resolver_choice: "canonical:foo@1.0.0"   // string
//     candidates:      ["canonical:foo@1.0.0", …]  // strings
//   }
//
// Presence turns on badges, hover detail, and edge
// annotations. Absence leaves the base graph unchanged, so the
// same panel renders 1.0 fixtures without CMP fields as well
// as any 1.0+ fixture that carries them.
//
// Fixture: /wasi-stack.xyflow.json (produced from
// scripts/wasi-stack.wac). Upload lets a user drop any other
// xyflow emit and view it locally without a round trip.

import React, { useCallback, useEffect, useMemo, useState } from 'react';
import {
  ReactFlow,
  Background,
  Controls,
  MiniMap,
  useNodesState,
  useEdgesState,
} from '@xyflow/react';
import dagre from 'dagre';
import '@xyflow/react/dist/style.css';

const NODE_W = 220;
const NODE_H = 72;

// Per-kind styling. Components carry the visual weight; imports
// sit upstream (dashed border, deprioritised); exports sit
// downstream (filled, terminal).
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

// Lens modes — controls how much CMP metadata surfaces on the
// nodes themselves. Hover detail is always available in the
// side inspector regardless of mode.
const LENS = {
  off: { key: 'off', label: 'Off' },
  badges: { key: 'badges', label: 'Badges' },
  full: { key: 'full', label: 'Full' },
};

const CMP_ACCENT = 'color-mix(in srgb, dodgerblue 65%, CanvasText 5%)';

// Left-to-right dagre layout, then hand React Flow the
// positioned nodes.
function layout(nodes, edges, lens) {
  const g = new dagre.graphlib.Graph();
  g.setDefaultEdgeLabel(() => ({}));
  g.setGraph({ rankdir: 'LR', nodesep: 40, ranksep: 96 });
  nodes.forEach((n) => g.setNode(n.id, { width: NODE_W, height: NODE_H }));
  edges.forEach((e) => g.setEdge(e.source, e.target));
  dagre.layout(g);
  return nodes.map((n) => {
    const { x, y } = g.node(n.id);
    const cmp = n.data?.cmp;
    const style = KIND_STYLE[n.type] ?? KIND_STYLE.component;
    return {
      ...n,
      position: { x: x - NODE_W / 2, y: y - NODE_H / 2 },
      style: cmp
        ? {
            ...style,
            // Faint accent stripe on any node carrying CMP.
            boxShadow: `inset 3px 0 0 ${CMP_ACCENT}`,
          }
        : style,
      data: {
        ...n.data,
        label: nodeLabel(n, lens),
      },
    };
  });
}

function annotateEdges(edges, lens) {
  return edges.map((e) => {
    if (!e.cmp) return e;
    // Resolver-choice edges get a solid-emphasis stroke and,
    // in full lens, an inline label. Multi-candidate edges are
    // dashed to signal a resolver decision took place.
    const multi = (e.cmp.candidates?.length ?? 0) > 1;
    return {
      ...e,
      style: {
        stroke: CMP_ACCENT,
        strokeWidth: 1.6,
        strokeDasharray: multi ? '6 3' : undefined,
      },
      label: lens === LENS.full.key ? e.cmp.resolver_choice : undefined,
      labelStyle: { fontSize: 10, fill: CMP_ACCENT },
      labelBgStyle: { fill: 'Canvas', opacity: 0.85 },
    };
  });
}

function nodeLabel(n, lens) {
  const pkg = n.data?.package;
  const title = n.data?.label ?? n.id;
  const cmp = n.data?.cmp;
  const showBadges = cmp && (lens === LENS.badges.key || lens === LENS.full.key);
  const capCount = cmp?.capabilities?.length ?? 0;
  const digest = cmp?.artifact_digest;
  const digestShort = digest ? shortDigest(digest) : null;
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 2 }}>
      <div style={{ fontWeight: 600 }}>{title}</div>
      {pkg && <div style={{ fontSize: 10, opacity: 0.7 }}>{pkg}</div>}
      {showBadges && (
        <div style={{
          display: 'flex',
          gap: 4,
          marginTop: 2,
          flexWrap: 'wrap',
        }}>
          {capCount > 0 && (
            <span title={cmp.capabilities.join('\n')} style={badgeStyle('cap')}>
              cap · {capCount}
            </span>
          )}
          {digestShort && (
            <span title={digest} style={badgeStyle('digest')}>
              {digestShort}
            </span>
          )}
          {lens === LENS.full.key && cmp.metadata &&
            Object.entries(cmp.metadata).slice(0, 2).map(([k, v]) => (
              <span key={k} title={`${k}: ${v}`} style={badgeStyle('meta')}>
                {k}
              </span>
            ))}
        </div>
      )}
    </div>
  );
}

function badgeStyle(kind) {
  const tint =
    kind === 'digest' ? 'mediumseagreen' :
    kind === 'meta' ? 'goldenrod' :
    'dodgerblue';
  return {
    fontSize: 9,
    padding: '1px 5px',
    borderRadius: 3,
    background: `color-mix(in srgb, ${tint} 22%, transparent)`,
    border: `1px solid color-mix(in srgb, ${tint} 55%, transparent)`,
    color: `color-mix(in srgb, ${tint} 85%, CanvasText)`,
    lineHeight: 1.4,
    whiteSpace: 'nowrap',
  };
}

function shortDigest(d) {
  // sha256:abcdef… → sha256:abcd…
  const idx = d.indexOf(':');
  if (idx < 0) return d.slice(0, 12) + (d.length > 12 ? '…' : '');
  const algo = d.slice(0, idx);
  const hex = d.slice(idx + 1);
  return `${algo}:${hex.slice(0, 6)}…`;
}

// Count how many nodes/edges carry CMP data, for the toolbar
// summary line and to keep the lens toggle honest.
function countCmp(raw) {
  if (!raw) return { nodes: 0, edges: 0 };
  const nodes = raw.nodes.filter((n) => n.data?.cmp).length;
  const edges = raw.edges.filter((e) => e.cmp).length;
  return { nodes, edges };
}

export default function PipelineGraphPanel() {
  const [raw, setRaw] = useState(null);
  const [error, setError] = useState(null);
  const [sourceLabel, setSourceLabel] = useState('wasi-stack.xyflow.json');
  const [lens, setLens] = useState(LENS.badges.key);
  const [selected, setSelected] = useState(null); // { kind: 'node'|'edge', payload }

  useEffect(() => {
    let cancelled = false;
    fetch('/wasi-stack.xyflow.json')
      .then((r) => {
        if (!r.ok) throw new Error(`fetch ${r.status}`);
        return r.json();
      })
      .then((json) => { if (!cancelled) setRaw(json); })
      .catch((e) => { if (!cancelled) setError(String(e)); });
    return () => { cancelled = true; };
  }, []);

  const cmpCount = useMemo(() => countCmp(raw), [raw]);

  const laidOut = useMemo(() => {
    if (!raw) return { nodes: [], edges: [] };
    const l = lens;
    return {
      nodes: layout(raw.nodes, raw.edges, l),
      edges: annotateEdges(raw.edges, l),
    };
  }, [raw, lens]);

  const [nodes, setNodes, onNodesChange] = useNodesState([]);
  const [edges, setEdges, onEdgesChange] = useEdgesState([]);

  useEffect(() => {
    setNodes(laidOut.nodes);
    setEdges(laidOut.edges);
  }, [laidOut, setNodes, setEdges]);

  const onUpload = useCallback((file) => {
    setError(null);
    const reader = new FileReader();
    reader.onload = () => {
      try {
        const json = JSON.parse(reader.result);
        if (!json.nodes || !json.edges) {
          throw new Error("missing 'nodes' or 'edges' arrays");
        }
        setRaw(json);
        setSourceLabel(file.name);
        setSelected(null);
      } catch (e) {
        setError(`invalid xyflow JSON: ${e.message}`);
      }
    };
    reader.readAsText(file);
  }, []);

  const onNodeClick = useCallback((_evt, node) => {
    const original = raw?.nodes.find((n) => n.id === node.id);
    if (original) setSelected({ kind: 'node', payload: original });
  }, [raw]);

  const onEdgeClick = useCallback((_evt, edge) => {
    const original = raw?.edges.find((e) => e.id === edge.id);
    if (original) setSelected({ kind: 'edge', payload: original });
  }, [raw]);

  return (
    <div>
      <p style={{ marginTop: 0 }}>
        Renders a wac-composition graph via <code>cognitionc graph
        --format xyflow</code>. Nodes: <em>components</em> (solid),
        <em> imports</em> (dashed), <em>exports</em> (filled). Edges
        flow left→right through dagre auto-layout. CMP-carrying
        nodes get a blue accent stripe; toggle the lens for badges
        or full detail. Click any node or edge for its full record.
      </p>
      <div style={{
        display: 'flex',
        gap: '0.75rem',
        alignItems: 'center',
        marginBottom: '0.75rem',
        flexWrap: 'wrap',
      }}>
        <label style={{
          padding: '0.35rem 0.75rem',
          border: '1px solid color-mix(in srgb, CanvasText 25%, transparent)',
          borderRadius: 4,
          cursor: 'pointer',
          fontSize: 13,
        }}>
          Upload xyflow.json
          <input
            type="file"
            accept=".json,application/json"
            style={{ display: 'none' }}
            onChange={(e) => {
              const f = e.target.files?.[0];
              if (f) onUpload(f);
            }}
          />
        </label>
        <div role="group" aria-label="CMP lens" style={{
          display: 'flex',
          gap: 0,
          border: '1px solid color-mix(in srgb, CanvasText 25%, transparent)',
          borderRadius: 4,
          overflow: 'hidden',
          fontSize: 12,
        }}>
          {Object.values(LENS).map((mode, i) => (
            <button
              key={mode.key}
              type="button"
              aria-pressed={lens === mode.key}
              onClick={() => setLens(mode.key)}
              style={{
                padding: '0.35rem 0.7rem',
                border: 'none',
                borderLeft: i === 0 ? 'none' :
                  '1px solid color-mix(in srgb, CanvasText 20%, transparent)',
                background: lens === mode.key
                  ? 'color-mix(in srgb, dodgerblue 25%, Canvas)'
                  : 'Canvas',
                color: 'CanvasText',
                cursor: 'pointer',
                fontSize: 12,
              }}
            >
              {mode.label}
            </button>
          ))}
        </div>
        <span style={{ fontSize: 12, opacity: 0.7 }}>
          source: <code>{sourceLabel}</code>
          {raw?.schema && <> · schema: <code>{raw.schema}</code></>}
          {raw && <> · {raw.nodes.length} nodes / {raw.edges.length} edges</>}
          {(cmpCount.nodes > 0 || cmpCount.edges > 0) && (
            <> · CMP: {cmpCount.nodes} nodes, {cmpCount.edges} edges</>
          )}
        </span>
      </div>
      {error && (
        <div role="alert" style={{
          padding: '0.5rem 0.75rem',
          background: 'color-mix(in srgb, tomato 20%, transparent)',
          border: '1px solid tomato',
          borderRadius: 4,
          fontSize: 13,
          marginBottom: '0.75rem',
        }}>
          {error}
        </div>
      )}
      <div style={{
        display: 'grid',
        gridTemplateColumns: selected ? 'minmax(0, 1fr) 280px' : 'minmax(0, 1fr)',
        gap: '0.75rem',
      }}>
        <div style={{
          height: 520,
          border: '1px solid color-mix(in srgb, CanvasText 15%, transparent)',
          borderRadius: 6,
          background: 'color-mix(in srgb, Canvas 95%, CanvasText 2%)',
        }}>
          <ReactFlow
            nodes={nodes}
            edges={edges}
            onNodesChange={onNodesChange}
            onEdgesChange={onEdgesChange}
            onNodeClick={onNodeClick}
            onEdgeClick={onEdgeClick}
            fitView
            proOptions={{ hideAttribution: true }}
          >
            <Background gap={20} />
            <Controls />
            <MiniMap pannable zoomable />
          </ReactFlow>
        </div>
        {selected && (
          <Inspector selected={selected} onClose={() => setSelected(null)} />
        )}
      </div>
    </div>
  );
}

function Inspector({ selected, onClose }) {
  const { kind, payload } = selected;
  const cmp = kind === 'node' ? payload.data?.cmp : payload.cmp;
  return (
    <aside style={{
      border: '1px solid color-mix(in srgb, CanvasText 15%, transparent)',
      borderRadius: 6,
      background: 'Canvas',
      padding: '0.75rem',
      fontSize: 12,
      lineHeight: 1.5,
      maxHeight: 520,
      overflow: 'auto',
    }}>
      <div style={{
        display: 'flex',
        alignItems: 'baseline',
        justifyContent: 'space-between',
        gap: '0.5rem',
        marginBottom: '0.5rem',
      }}>
        <strong style={{ fontSize: 13 }}>
          {kind === 'node' ? 'Node' : 'Edge'} · <code>{payload.id}</code>
        </strong>
        <button
          type="button"
          onClick={onClose}
          aria-label="Close inspector"
          style={{
            background: 'transparent',
            border: 'none',
            color: 'CanvasText',
            opacity: 0.6,
            fontSize: 16,
            cursor: 'pointer',
            padding: 0,
          }}
        >×</button>
      </div>
      {kind === 'node' && (
        <>
          <Row k="type" v={payload.type} />
          <Row k="label" v={payload.data?.label} />
          {payload.data?.package && <Row k="package" v={payload.data.package} mono />}
        </>
      )}
      {kind === 'edge' && (
        <>
          <Row k="source" v={payload.source} mono />
          <Row k="target" v={payload.target} mono />
        </>
      )}
      {cmp ? (
        <>
          <div style={{
            marginTop: '0.75rem',
            marginBottom: '0.35rem',
            fontSize: 11,
            textTransform: 'uppercase',
            letterSpacing: '0.05em',
            opacity: 0.7,
          }}>
            CMP metadata
          </div>
          {cmp.capabilities && cmp.capabilities.length > 0 && (
            <div style={{ marginBottom: '0.5rem' }}>
              <div style={{ fontSize: 11, opacity: 0.75, marginBottom: 2 }}>
                capabilities
              </div>
              <div style={{ display: 'flex', gap: 4, flexWrap: 'wrap' }}>
                {cmp.capabilities.map((c) => (
                  <code key={c} style={{
                    fontSize: 11,
                    padding: '1px 5px',
                    background: 'color-mix(in srgb, dodgerblue 15%, transparent)',
                    borderRadius: 3,
                  }}>{c}</code>
                ))}
              </div>
            </div>
          )}
          {cmp.artifact_digest && (
            <Row k="artifact_digest" v={cmp.artifact_digest} mono wrap />
          )}
          {cmp.resolver_choice && (
            <Row k="resolver_choice" v={cmp.resolver_choice} mono />
          )}
          {cmp.candidates && cmp.candidates.length > 0 && (
            <div style={{ marginBottom: '0.5rem' }}>
              <div style={{ fontSize: 11, opacity: 0.75, marginBottom: 2 }}>
                candidates
              </div>
              <ul style={{ margin: 0, paddingLeft: '1.1em' }}>
                {cmp.candidates.map((c) => (
                  <li key={c}>
                    <code style={{
                      fontSize: 11,
                      opacity: c === cmp.resolver_choice ? 1 : 0.65,
                      fontWeight: c === cmp.resolver_choice ? 600 : 400,
                    }}>{c}</code>
                  </li>
                ))}
              </ul>
            </div>
          )}
          {cmp.metadata && Object.keys(cmp.metadata).length > 0 && (
            <div>
              <div style={{ fontSize: 11, opacity: 0.75, marginBottom: 2 }}>
                metadata
              </div>
              {Object.entries(cmp.metadata).map(([k, v]) => (
                <Row key={k} k={k} v={String(v)} mono />
              ))}
            </div>
          )}
        </>
      ) : (
        <div style={{ marginTop: '0.75rem', opacity: 0.6, fontStyle: 'italic' }}>
          No CMP metadata on this {kind}.
        </div>
      )}
    </aside>
  );
}

function Row({ k, v, mono, wrap }) {
  if (v == null || v === '') return null;
  return (
    <div style={{
      display: 'grid',
      gridTemplateColumns: '90px 1fr',
      gap: '0.5rem',
      marginBottom: '0.25rem',
    }}>
      <span style={{ opacity: 0.7 }}>{k}</span>
      <span style={{
        fontFamily: mono ? 'ui-monospace, monospace' : 'inherit',
        fontSize: mono ? 11 : 12,
        wordBreak: wrap ? 'break-all' : 'normal',
      }}>{v}</span>
    </div>
  );
}
