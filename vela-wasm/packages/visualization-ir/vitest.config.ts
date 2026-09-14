import { defineConfig } from "vitest/config";

// Node environment — the viz-IR compiler is pure functions over
// strings, no DOM required. Consumers that mount the compiled shape
// into a `<vela-chart>` do that under `@wasmos/visualization`'s own
// happy-dom-backed test suite.
export default defineConfig({
  test: {
    environment: "node",
    include: ["src/**/*.test.ts"],
  },
});
