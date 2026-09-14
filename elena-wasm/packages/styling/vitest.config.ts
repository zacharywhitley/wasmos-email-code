import { defineConfig } from "vitest/config";

// happy-dom for style-element insertion + theme swap tests.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
