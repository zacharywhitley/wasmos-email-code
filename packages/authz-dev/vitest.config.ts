import { defineConfig } from "vitest/config";

// Node environment — the provider is pure JS with no DOM surface.
export default defineConfig({
  test: {
    include: ["src/**/*.test.ts"],
  },
});
