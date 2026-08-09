import { defineConfig } from "vitest/config";

// happy-dom mirrors sibling packages (@vela/reactive, @vela/router,
// @wasmos/blob-store). The @vela/code-render suite is pure JS — no
// document / window access — but the shared environment keeps a
// downstream consumer wiring the output into a real page from having
// to switch environments to extend the suite.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
