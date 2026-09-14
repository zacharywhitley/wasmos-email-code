import { defineConfig } from "vitest/config";

// happy-dom keeps the harness environment-parity with sibling
// @wasmos/dataset — the blob-store suite itself is pure JS and
// runs equally well under node, but the shared happy-dom
// environment means a downstream consumer wiring a browser-side
// blob upload into a test can extend this suite without
// switching environments.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
