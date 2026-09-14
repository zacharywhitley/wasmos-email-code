import { defineConfig } from "vitest/config";

// happy-dom keeps the harness environment-parity with sibling
// @wasmos/blob-store + @wasmos/dataset — the rich-text-doc suite
// itself is pure JS and runs equally well under node, but the
// shared happy-dom environment means a downstream consumer wiring
// a browser-side BroadcastChannel-fronted document store into a
// test can extend this suite without switching environments.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
