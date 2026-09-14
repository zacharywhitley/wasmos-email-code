import { defineConfig } from "vitest/config";

// happy-dom for the DOM-facing primitives: `derive` targets DOM
// selectors and subscribes to `input` events; the bootstrap layer
// scans `<script data-derive="...">` at boot. Pure-computation
// primitives (`compute`) don't need it, but keeping one environment
// per package keeps the suite hermetic.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
