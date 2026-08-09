import { defineConfig } from "vitest/config";

// Node environment — the bridge is runtime-agnostic (browser + Node +
// Cloudflare Workers all speak the same driver contract), and vitest's
// happy-dom environment adds no value for the pure-data code paths this
// package exposes. The integration tests dynamically import W1a-emitted
// `.runtime-guest.mjs` fixtures under a stub driver — no real wasm boot.
export default defineConfig({
  test: {
    environment: "node",
    include: ["src/**/*.test.ts"],
  },
});
