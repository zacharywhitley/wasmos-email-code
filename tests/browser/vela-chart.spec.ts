// tests/browser/vela-chart.spec.ts
//
// Placeholder for the D-018 Phase-1 <vela-chart> reference-component
// end-to-end spec. The example (examples/vela-chart, port 5199) is
// live and exercised by the packages/visualization vitest suite in
// happy-dom; a real cross-browser spec against a Vite-served page —
// verifying D3 output paints, click writes selection, apply-delta
// re-renders — is a PR follow-up.
//
// When this spec is filled in, add the corresponding entry to
// tests/browser/playwright.config.ts SPECS map:
//
//   "vela-chart": [server("vela-chart", 5199)],
//
// and to justfile's test-browser recipe:
//
//   cd tests/browser && TEST_SPECS=vela-chart pnpm test
//
// PR follow-up: full end-to-end vela-chart spec.

import { test } from "@playwright/test";

test.skip("PR follow-up: end-to-end vela-chart spec", () => {
    // See the file-level comment. The happy-dom vitest suite in
    // packages/visualization/src/vela-chart.test.ts covers the wire
    // behaviour (setData / applyDelta / setSelection / resize + the
    // vela-chart-selection event) and gates the Phase-1 landing.
    // A Playwright spec adds cross-browser paint verification.
});
