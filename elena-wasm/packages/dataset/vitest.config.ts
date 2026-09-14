import { defineConfig } from "vitest/config";

// happy-dom for the vela-chart wiring test — subscribeToChart pipes
// a subscription's initial + delta updates into a live
// <vela-chart> instance, so the harness needs a DOM. The
// dataset-shape + subscription round-trip tests would run under
// node just as well, but a single environment for the suite keeps
// the config short.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
