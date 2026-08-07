import { defineConfig } from "vitest/config";

// node is enough for the Phase-1 suite — the whole point of D-019
// §"The sandbox framing" trusted-realm path is that a JS host
// component is a plain ES module the loader can dynamic-import.
// No DOM is touched. If a Phase-2 test wants a Worker or
// happy-dom, the config can switch per-test with
// `// @vitest-environment happy-dom`.
export default defineConfig({
  test: {
    environment: "node",
    include: ["src/**/*.test.ts", "scripts/**/*.test.mjs"],
  },
});
