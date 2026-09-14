import { defineConfig } from "vitest/config";

// happy-dom keeps the environment aligned with @vela/reactive's suite —
// browser-history binding and Router integrations that touch the reactive
// graph need a `window` + `document`. Pattern-parsing / matching tests
// are pure JS and don't require any of it, but using one env across the
// package avoids per-file environment branching.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
