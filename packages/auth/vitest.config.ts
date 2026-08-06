import { defineConfig } from "vitest/config";

// happy-dom for the state-store subscription tests — the presentational
// `require()` gate updates DOM affordances (aria-disabled, hidden), and
// the accessor tests exercise the framework-adapter integration point.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
