// subscribeToChart — the D-018 Phase-2 wiring helper. Pipes a
// `Dataset` subscription's initial + delta updates into a
// `<vela-chart>` reference component's setData / applyDelta.
//
// The helper deliberately does not import <vela-chart>'s custom
// element class — it only relies on the four public methods
// (`setData` / `applyDelta` / `setSelection` / `resize`) that any
// `wasmos:viz/visualization` implementer surfaces. That way a
// caller can pass in a Wasm-hosted renderer, a React wrapper, or a
// remote-view proxy and the pipe stays the same.

import type { QuerySpec } from "./types.js";
import type { Dataset, Subscription } from "./runtime.js";
import { subscribeWithCallbacks } from "./runtime.js";
import type { WasmosVizVisualization } from "@wasmos/protocol/viz";

/**
 * The subset of the `<vela-chart>` public surface `subscribeToChart`
 * writes to. Structural — any WIT-shape visualization implementer
 * satisfies it, so the wiring works uniformly across the D-018
 * Phase-1 `<vela-chart>` reference, a React `<VelaChart>` wrapper,
 * a WasmMachine-hosted renderer, or a remote-view proxy.
 */
export type ChartSink = Pick<
  WasmosVizVisualization,
  "setData" | "applyDelta"
>;

export interface SubscribeToChartOptions {
  /** Fired if the subscription itself errored. Not fired on
   * `close()`. */
  onError?: (err: unknown) => void;
}

/**
 * Subscribe to a `dataset` live query and pipe every update into
 * `chart`. Returns the `Subscription` handle so the caller drops
 * it (or calls `.close()`) to unsubscribe.
 *
 * Usage — the D-018 Phase-2 "live query" pattern:
 *
 *   const sub = await subscribeToChart(dataset, {
 *     sql: "SELECT category, value FROM sales",
 *     parameters: { tag: "positional", val: [] },
 *   }, chartElement);
 *
 *   // Later, on teardown:
 *   sub.close();
 *
 * The wire semantics:
 *
 *   - The first update is `initial` → `chart.setData(payload)`.
 *   - Every subsequent update is `delta` → `chart.applyDelta(payload)`.
 *   - The provider's cadence + delta granularity are opaque; the
 *     helper does not batch or coalesce.
 */
export async function subscribeToChart(
  dataset: Dataset,
  query: QuerySpec,
  chart: ChartSink,
  opts: SubscribeToChartOptions = {},
): Promise<Subscription> {
  const sub = await dataset.subscribe(query);
  return subscribeWithCallbacks(sub, {
    onInitial: (data) => chart.setData(data),
    onDelta: (delta) => chart.applyDelta(delta),
    onError: opts.onError,
  });
}
