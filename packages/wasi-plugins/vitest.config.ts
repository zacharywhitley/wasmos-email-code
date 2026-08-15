import { defineConfig } from "vitest/config";

// Node environment — the WASI plugins are runtime-agnostic (they only
// need crypto.getRandomValues + performance.now + Date.now, all present
// in Node 20+). jsdom / happy-dom add no value for the pure-data code
// paths this package exposes.
export default defineConfig({
  test: {
    environment: "node",
    include: ["src/**/*.test.ts"],
  },
});
