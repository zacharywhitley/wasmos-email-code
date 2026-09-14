import { defineConfig } from "vitest/config";

// happy-dom for the <vela-chart> reference-component tests — the
// suite mounts the custom element, exercises the four Visualization
// verbs, and inspects the SVG marks / DOM affordances the D3 renderer
// produces. D3 v7 works under happy-dom because it interacts with
// the DOM through standard-DOM APIs (setAttribute / appendChild),
// not layout-computation APIs happy-dom skips.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
