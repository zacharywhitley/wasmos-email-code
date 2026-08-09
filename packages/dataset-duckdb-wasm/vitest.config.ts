import { defineConfig } from "vitest/config";

// happy-dom for the adapter round-trip tests — the tests inject a
// mock connection interface so no actual duckdb-wasm Worker boots
// under the test harness. happy-dom does NOT ship a real `Worker`
// with wasm streaming — booting `@duckdb/duckdb-wasm` end-to-end
// under vitest is deferred to a browser-side integration test (the
// vela-dashboard demo exercises the real boot path in Vite / a
// chromium instance).
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
