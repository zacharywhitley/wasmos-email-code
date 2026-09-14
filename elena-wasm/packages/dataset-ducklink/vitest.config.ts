import { defineConfig } from "vitest/config";

// happy-dom for the adapter round-trip tests. The tests inject a
// minimal `DuckLinkDatabase` mock — the WIT-derived object surface
// the adapter consumes — so no actual DuckLink component instantiates
// under the vitest harness (happy-dom doesn't provide a real
// `WebAssembly.instantiate`-capable environment for a 40 MB wasip2
// component, and the wasi-polyfill boot chain wants JSPI). The real
// browser boot is exercised end-to-end by the vela-dashboard demo
// running under Vite + a chromium probe.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
