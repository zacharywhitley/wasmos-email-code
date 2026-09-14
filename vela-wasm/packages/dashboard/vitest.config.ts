import { defineConfig } from "vitest/config";

// happy-dom keeps the environment aligned with sibling packages
// (@vela/reactive, @vela/router, @wasmos/visualization) — the host
// mounts <vela-chart> elements and dispatches selection events, both
// of which need a `document` + `window`. Non-DOM specs run under the
// same env for parity.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
