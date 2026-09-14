import { defineConfig } from "vitest/config";

// happy-dom keeps the environment aligned with @vela/reactive's own
// suite — the bridge cells themselves are pure JS, but a test that
// composes them with `derive` needs a DOM to bind against, and
// @vela/reactive's scheduler probes `requestAnimationFrame` at
// module-load time. Keeping one env avoids per-test-env branching.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
