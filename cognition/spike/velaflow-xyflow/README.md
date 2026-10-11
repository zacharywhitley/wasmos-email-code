# VelaFlow xyFlow feasibility spike — §69

Proves that `@xyflow/system` can drive a graph editor without React
and without a Svelte runtime, per the eight acceptance criteria in
`docs/spec/cognition-component-pipeline-framework.md` §69.

## Run

```
cd spike/velaflow-xyflow
pnpm install         # or npm / yarn
pnpm dev             # http://localhost:5310
```

Vite's `resolve.alias` (`vite.config.ts`) points `@xyflow/system`
straight at `~/git/xyflow/packages/system/src/index.ts` — no dist
build required in xyflow; source-level hot reload works.

## Acceptance criteria

| # | Criterion                          | Wiring                                                                                    |
|---|------------------------------------|-------------------------------------------------------------------------------------------|
| 1 | render Vela nodes                  | `VelaFlow.buildNode` — plain DOM `.vf-node` per store entry                              |
| 2 | pan/zoom                           | `XYPanZoom({ domNode, ... })` from `@xyflow/system` — d3-zoom based, framework-free       |
| 3 | drag nodes                         | Hand-rolled pointer capture in `onNodePointerDown` — see *deferred* below                 |
| 4 | connect two handles                | `XYHandle.onPointerDown(...)` in `onHandlePointerDown` → `onConnect` → `store.addEdge`    |
| 5 | custom connection validation       | `flow.setValidation(pred)` → threaded into `XYHandle` as `isValidConnection`              |
| 6 | custom edges                       | `getBezierPath(...)` from `@xyflow/system` renders SVG paths + a dashed live preview      |
| 7 | no React dependency                | Zero `react*` imports; `package.json` has no React entry                                  |
| 8 | no Svelte runtime dependency       | Zero `svelte*` imports; `package.json` has no Svelte entry                                |

The HUD in the running page lights each pill as its code path
executes (drag a node, wheel-zoom the canvas, drag from one handle
to another).

## Outcome

**Feasible.** `@xyflow/system` is genuinely framework-agnostic at the
level required by §68. The only runtime dependencies it pulls in are
`d3-{zoom,drag,selection,interpolate,transition}` — no framework
sentinels. `XYPanZoom` and `XYHandle` accept a `domNode` + callbacks
and return imperative instances; `getBezierPath` is a pure geometry
function. All of that composes cleanly with a hand-authored vanilla
store.

Reference against `~/git/xyflow`: version `0.0.81` of
`@xyflow/system`, exports catalogued at `packages/system/src/index.ts`.

## Deferred

- **`XYDrag`** was not exercised. Its parameter surface expects a
  `nodeExtent` / `snapGrid` / auto-pan / drag-item contract driven by
  a whole-store snapshot; hand-rolling drag here proves the DOM +
  coordinate system are compatible with the pan/zoom transform (drags
  divide by `viewport.zoom`) without pulling that surface in. A real
  Vela binding should adopt `XYDrag` in Phase 1 for multi-select /
  auto-pan / node-extent enforcement.
- **`getSmoothStepPath` / `getStraightPath`** — only `getBezierPath`
  was demoed. Same signature shape; trivial follow-on.
- **`XYMinimap` / `XYResizer`** — not on the §69 criteria list; leave
  for a later spike if VelaFlow needs them.

## Files

- `vite.config.ts` — alias to xyflow source
- `tsconfig.json` — matches Vite's `moduleResolution: bundler`
- `src/velaflow.ts` — the whole vanilla binding (~300 LOC)
- `src/main.ts` — sample graph + criteria wiring
- `src/styles.css` — spike styling
- `index.html` — HUD + mount point

## Contingency (§69 fallback)

If a *future* attempt hits a xyflow assumption that can't be met by
Vela's model, §69 says evaluate Rete.js. This spike found no such
blocker, so proceed on the xyflow track.
