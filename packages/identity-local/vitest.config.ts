import { defineConfig } from "vitest/config";

// Node environment — the provider is pure JS + fetch. Tests stub fetch
// via a caller-supplied fn rather than driving a real network round
// trip.
export default defineConfig({
  test: {
    include: ["src/**/*.test.ts"],
  },
});
