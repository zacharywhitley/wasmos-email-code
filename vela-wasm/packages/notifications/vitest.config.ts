import { defineConfig } from "vitest/config";

// happy-dom keeps the harness environment-parity with sibling
// @wasmos/blob-store + @wasmos/rich-text-doc + @wasmos/dataset —
// this suite exercises a BroadcastChannel round-trip via a paired
// mock (no need for actual BC), but the shared happy-dom environment
// means a downstream consumer wiring the real global BroadcastChannel
// into a test can extend this suite without switching environments.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
