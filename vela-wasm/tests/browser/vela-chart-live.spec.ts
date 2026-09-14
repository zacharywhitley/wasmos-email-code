// tests/browser/vela-chart-live.spec.ts
//
// Placeholder for the D-018 Phase-2 <vela-chart> live-query
// end-to-end spec. Landing a full Playwright suite for the "Live
// query" mode of the vela-chart example is a Phase-3 follow-up
// (see PLAN.md §14.6 "Shipped 2026-08-07" note) — the Phase-2
// landing gates on the packages/dataset vitest suite +
// wasmos-dataset-duckdb tokio integration tests + the vela-chart
// example being toggleable between static + live modes in the
// hand-run dev-server smoke test.
//
// The full Playwright spec, when it lands, will drive the golden
// path:
//
//   1. Boot the vela-chart example on 5199.
//   2. Assert Static mode renders the 5-row seed as bars.
//   3. Click the "Live query" toggle; assert the row count matches
//      the mock provider's initial payload.
//   4. Click "Add bar"; assert the bar count grows via the delta
//      path (mock.mutate.push → subscription → applyDelta).
//   5. Toggle back to Static; assert the subscription is closed
//      (no more mutations propagate) and the static payload is
//      restored.
//
// The DBSP-native delta subscription (Phase-3 per D-018
// §"Follows-from") will slot in behind this spec's assertions
// without changing the surface behaviour it pins down.

import { test } from "@playwright/test";

test.skip(
    "vela-chart — live-query mode end-to-end (Phase-3 follow-up)",
    () => {
        // Intentionally empty. See the file-header comment.
    },
);
