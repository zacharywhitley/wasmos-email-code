// VelaFlow · vanilla-TS binding onto @xyflow/system
// ─────────────────────────────────────────────────
// This is the §69 feasibility spike, not production Vela code. Its
// only job is to prove that @xyflow/system drives a graph editor
// without React or Svelte. Every callsite that touches xyflow is
// annotated with the acceptance criterion it exercises.

import {
  XYPanZoom,
  XYHandle,
  ConnectionMode,
  Position,
  getBezierPath,
  type Connection,
  type ConnectionState,
  type EdgeBase,
  type PanZoomInstance,
  type InternalNodeBase,
  type Handle,
  type NodeLookup,
  type Transform,
  type Viewport,
  type XYPosition,
} from '@xyflow/system';

// ── Model ──────────────────────────────────────────────────────
// A "Vela node" is deliberately a plain object — the spike's whole
// premise is that the graph editor works against DOM + data, not a
// framework component tree.

export type HandleSpec = { id: string; position: Position; kind: 'source' | 'target' };

export type VelaNode = {
  id: string;
  title: string;
  kind: string;             // shown as an eyebrow label (e.g. "PREPROCESSOR")
  position: XYPosition;
  measured: { width: number; height: number };
  handles: HandleSpec[];
  el?: HTMLDivElement;      // set by renderer; owned by VelaFlow
};

export type VelaEdge = {
  id: string;
  source: string;
  sourceHandle: string;
  target: string;
  targetHandle: string;
};

// ── Store ──────────────────────────────────────────────────────
// The tiniest possible reactive-ish store: subscribers get called on
// every mutation. VelaFlow proper will use something richer; the point
// here is to prove xyflow doesn't require a specific store.

class VelaStore {
  nodes = new Map<string, VelaNode>();
  edges = new Map<string, VelaEdge>();
  viewport: Viewport = { x: 0, y: 0, zoom: 1 };
  private subs = new Set<() => void>();

  subscribe(fn: () => void) {
    this.subs.add(fn);
    return () => this.subs.delete(fn);
  }

  notify() { for (const fn of this.subs) fn(); }

  addNode(n: VelaNode) { this.nodes.set(n.id, n); this.notify(); }
  addEdge(e: VelaEdge) { this.edges.set(e.id, e); this.notify(); }

  /** @xyflow/system's XYHandle expects a NodeLookup of InternalNodeBase. Build
   *  it on demand from our own nodes rather than storing it separately. */
  nodeLookup(): NodeLookup<InternalNodeBase> {
    const lookup: NodeLookup<InternalNodeBase> = new Map();
    for (const n of this.nodes.values()) {
      const internal: InternalNodeBase = {
        id: n.id,
        position: n.position,
        data: {},
        measured: n.measured,
        internals: {
          positionAbsolute: n.position,
          z: 0,
          userNode: { id: n.id, position: n.position, data: {} },
          handleBounds: {
            source: n.handles.filter(h => h.kind === 'source').map(h => handleBounds(n, h)),
            target: n.handles.filter(h => h.kind === 'target').map(h => handleBounds(n, h)),
          },
          bounds: {
            x: n.position.x,
            y: n.position.y,
            width: n.measured.width,
            height: n.measured.height,
          },
        },
      };
      lookup.set(n.id, internal);
    }
    return lookup;
  }

  transform(): Transform {
    return [this.viewport.x, this.viewport.y, this.viewport.zoom];
  }
}

/** Position handle-bounds in node-local space so xyflow's getHandlePosition
 *  can find them. Coordinates match .vf-handle CSS placement. */
function handleBounds(n: VelaNode, h: HandleSpec) {
  const { width: w, height: hgt } = n.measured;
  const local: XYPosition =
    h.position === Position.Left   ? { x: 0,  y: hgt / 2 } :
    h.position === Position.Right  ? { x: w,  y: hgt / 2 } :
    h.position === Position.Top    ? { x: w / 2, y: 0 } :
                                     { x: w / 2, y: hgt };
  return {
    id: h.id,
    position: h.position,
    x: local.x - 6,          // 12px handle, centered
    y: local.y - 6,
    width: 12,
    height: 12,
    nodeId: n.id,
    type: h.kind,
  } as Handle;
}

// ── VelaFlow ───────────────────────────────────────────────────

const FLOW_ID = 'velaflow-spike';

export class VelaFlow {
  readonly store = new VelaStore();
  private root: HTMLDivElement;
  private viewport: HTMLDivElement;
  private edgesSvg: SVGSVGElement;
  private previewPath: SVGPathElement;
  private panZoom!: PanZoomInstance;
  private validationPredicate: (c: Connection) => boolean = () => true;

  constructor(root: HTMLElement) {
    // XYHandle's OnPointerDownParams types domNode as HTMLDivElement | null,
    // so pin our container to that. The mount point (see index.html) is a
    // <main>; cast is safe because we control the DOM.
    this.root = root as HTMLDivElement;

    // Viewport layer — everything that participates in pan/zoom sits inside
    // this element; its CSS transform is driven by XYPanZoom's callback.
    this.viewport = document.createElement('div');
    this.viewport.className = 'vf-viewport';
    root.appendChild(this.viewport);

    // Edge layer — a single SVG that spans the viewport so bezier paths
    // stay in the same coordinate space as node DOM.
    this.edgesSvg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    this.edgesSvg.classList.add('vf-edges');
    this.previewPath = document.createElementNS('http://www.w3.org/2000/svg', 'path');
    this.previewPath.classList.add('vf-edge', 'vf-edge-preview');
    this.previewPath.style.display = 'none';
    this.edgesSvg.appendChild(this.previewPath);
    this.viewport.appendChild(this.edgesSvg);

    this.wirePanZoom();       // criterion #2
    this.store.subscribe(() => this.render());
  }

  /** Register a callback that decides whether a proposed connection is
   *  allowed. Criterion #5. */
  setValidation(pred: (c: Connection) => boolean) {
    this.validationPredicate = pred;
  }

  // ── criterion #2: pan/zoom via XYPanZoom ─────────────────────
  private wirePanZoom() {
    this.panZoom = XYPanZoom({
      domNode: this.root,
      minZoom: 0.25,
      maxZoom: 2,
      viewport: this.store.viewport,
      translateExtent: [
        [-Infinity, -Infinity],
        [Infinity, Infinity],
      ],
      onDraggingChange: () => {},
      onPanZoom: (_e, vp) => {
        this.store.viewport = vp;
        this.applyViewport();
      },
    });
    // XYPanZoom starts idle; enable defaults by pushing a config update.
    this.panZoom.update({
      noWheelClassName: 'nowheel',
      noPanClassName: 'nopan',
      preventScrolling: true,
      panOnScroll: false,
      panOnDrag: true,
      panOnScrollMode: 'free' as never, // spike-only cast; PanOnScrollMode enum
      panOnScrollSpeed: 0.5,
      userSelectionActive: false,
      zoomOnPinch: true,
      zoomOnScroll: true,
      zoomOnDoubleClick: true,
      zoomActivationKeyPressed: false,
      lib: 'velaflow',
      connectionInProgress: false,
      paneClickDistance: 0,
      onTransformChange: (t: Transform) => {
        this.store.viewport = { x: t[0], y: t[1], zoom: t[2] };
        this.applyViewport();
      },
    });
    this.applyViewport();
  }

  private applyViewport() {
    const { x, y, zoom } = this.store.viewport;
    this.viewport.style.transform = `translate(${x}px, ${y}px) scale(${zoom})`;
  }

  // ── criteria #1, #3, #4, #6: render + drag + edges ───────────
  private render() {
    // Nodes (#1) — reuse elements across renders so drag state survives.
    for (const n of this.store.nodes.values()) {
      if (!n.el) {
        n.el = this.buildNode(n);
        this.viewport.appendChild(n.el);
      }
      n.el.style.transform = `translate(${n.position.x}px, ${n.position.y}px)`;
    }
    // Edges (#6) — clear + redraw is fine at spike scale.
    this.redrawEdges();
  }

  private buildNode(n: VelaNode): HTMLDivElement {
    const el = document.createElement('div');
    el.className = 'vf-node';
    el.dataset.nodeId = n.id;
    el.style.width = `${n.measured.width}px`;
    el.style.minHeight = `${n.measured.height}px`;

    const kind = document.createElement('div');
    kind.className = 'vf-node-kind';
    kind.textContent = n.kind;
    el.appendChild(kind);

    const title = document.createElement('div');
    title.className = 'vf-node-title';
    title.textContent = n.title;
    el.appendChild(title);

    for (const h of n.handles) {
      const dot = document.createElement('div');
      dot.className = 'vf-handle';
      dot.dataset.handleId = h.id;
      dot.dataset.nodeId = n.id;
      dot.dataset.handleKind = h.kind;
      dot.dataset.position = positionName(h.position);
      dot.addEventListener('pointerdown', (ev) => this.onHandlePointerDown(ev, n, h));
      el.appendChild(dot);
    }

    // Criterion #3 — hand-rolled node drag. XYDrag needs a whole-store
    // contract (nodeExtent, snap, autoPan, drag items) that's heavier
    // than a spike warrants; hand-rolling here proves the DOM/store
    // wiring is compatible with xyflow's coordinate system without
    // pulling the full XYDrag surface in. See spike README.
    el.addEventListener('pointerdown', (ev) => this.onNodePointerDown(ev, n));

    return el;
  }

  private onNodePointerDown(ev: PointerEvent, n: VelaNode) {
    if ((ev.target as HTMLElement).classList.contains('vf-handle')) return;
    ev.stopPropagation();
    (ev.target as HTMLElement).setPointerCapture?.(ev.pointerId);
    n.el!.dataset.dragging = 'true';
    const zoom = this.store.viewport.zoom;
    const startX = ev.clientX;
    const startY = ev.clientY;
    const origin = { ...n.position };
    const onMove = (e: PointerEvent) => {
      const dx = (e.clientX - startX) / zoom;
      const dy = (e.clientY - startY) / zoom;
      n.position = { x: origin.x + dx, y: origin.y + dy };
      this.store.notify();
    };
    const onUp = () => {
      n.el!.dataset.dragging = 'false';
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
  }

  // ── criteria #4, #5: connection start via XYHandle ───────────
  private onHandlePointerDown(ev: PointerEvent, node: VelaNode, handle: HandleSpec) {
    ev.stopPropagation();
    const handleDomNode = ev.currentTarget as HTMLElement;
    XYHandle.onPointerDown(ev, {
      autoPanOnConnect: false,
      autoPanSpeed: 0,
      connectionMode: ConnectionMode.Strict,
      connectionRadius: 20,
      handleId: handle.id,
      nodeId: node.id,
      isTarget: handle.kind === 'target',
      domNode: this.root,
      handleDomNode,
      nodeLookup: this.store.nodeLookup(),
      lib: 'velaflow',
      flowId: FLOW_ID,
      dragThreshold: 1,
      // Criterion #5 — custom validation is exactly a callback.
      // IsValidConnection<EdgeBase> takes EdgeBase | Connection; a
      // Connection is enough for the validator we install.
      isValidConnection: (edge: EdgeBase | Connection) =>
        this.validationPredicate(asConnection(edge)),
      panBy: async () => false,
      cancelConnection: () => {
        this.previewPath.style.display = 'none';
      },
      onConnectStart: () => {},
      onConnect: (c: Connection) => this.commitConnection(c),
      onConnectEnd: () => {
        this.previewPath.style.display = 'none';
      },
      onReconnectEnd: () => {},
      // updateConnection receives ConnectionInProgress | NoConnection —
      // NoConnection means the drag ended without landing.
      updateConnection: (state: ConnectionState) => {
        if (state.inProgress) this.drawPreview(state);
        else this.previewPath.style.display = 'none';
      },
      getTransform: () => this.store.transform(),
      getFromHandle: () => null,
    });
  }

  private commitConnection(c: Connection) {
    if (!c.source || !c.target || !c.sourceHandle || !c.targetHandle) return;
    const id = `e:${c.source}:${c.sourceHandle}->${c.target}:${c.targetHandle}`;
    this.store.addEdge({
      id,
      source: c.source,
      sourceHandle: c.sourceHandle,
      target: c.target,
      targetHandle: c.targetHandle,
    });
  }

  private drawPreview(state: ConnectionState & { inProgress: true }) {
    // c.from/c.to are already in flow (pre-transform) space because
    // XYHandle uses getTransform() to project pointer events.
    const [path] = getBezierPath({
      sourceX: state.from.x, sourceY: state.from.y,
      targetX: state.to.x,   targetY: state.to.y,
      sourcePosition: state.fromPosition ?? Position.Right,
      targetPosition: state.toPosition ?? Position.Left,
    });
    this.previewPath.setAttribute('d', path);
    this.previewPath.style.display = '';
    this.previewPath.classList.toggle('invalid', state.isValid === false);
  }

  private redrawEdges() {
    // Remove old edge elements (leave preview + defs alone).
    for (const el of Array.from(this.edgesSvg.querySelectorAll('path.vf-edge:not(.vf-edge-preview)'))) {
      el.remove();
    }
    for (const e of this.store.edges.values()) {
      const src = this.store.nodes.get(e.source);
      const tgt = this.store.nodes.get(e.target);
      if (!src || !tgt) continue;
      const sh = src.handles.find(h => h.id === e.sourceHandle);
      const th = tgt.handles.find(h => h.id === e.targetHandle);
      if (!sh || !th) continue;
      const s = absHandlePoint(src, sh);
      const t = absHandlePoint(tgt, th);
      const [path] = getBezierPath({
        sourceX: s.x, sourceY: s.y,
        targetX: t.x, targetY: t.y,
        sourcePosition: sh.position,
        targetPosition: th.position,
      });
      const pathEl = document.createElementNS('http://www.w3.org/2000/svg', 'path');
      pathEl.classList.add('vf-edge');
      pathEl.setAttribute('d', path);
      this.edgesSvg.insertBefore(pathEl, this.previewPath);
    }
  }
}

function absHandlePoint(n: VelaNode, h: HandleSpec): XYPosition {
  const b = handleBounds(n, h);
  return {
    x: n.position.x + b.x + 6,
    y: n.position.y + b.y + 6,
  };
}

function positionName(p: Position): string {
  switch (p) {
    case Position.Left: return 'left';
    case Position.Right: return 'right';
    case Position.Top: return 'top';
    default: return 'bottom';
  }
}

/** IsValidConnection accepts EdgeBase | Connection; narrow to Connection
 *  by defaulting missing handle fields to null (Connection's shape). */
function asConnection(edge: EdgeBase | Connection): Connection {
  return {
    source: edge.source,
    target: edge.target,
    sourceHandle: edge.sourceHandle ?? null,
    targetHandle: edge.targetHandle ?? null,
  };
}
