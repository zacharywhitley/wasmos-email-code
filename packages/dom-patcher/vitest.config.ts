import { defineConfig } from "vitest/config";

// happy-dom is the lighter of the two common DOM shims and covers
// every API DomPatcher touches (Element, Text, toggleAttribute,
// replaceWith, insertBefore, classList). No Node-level globals are
// mocked; the patcher's rAF fallback catches the missing global.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
