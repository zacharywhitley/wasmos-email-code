import { defineConfig } from "vitest/config";

// happy-dom gives every test file a DOM environment. Lexical mounts
// against a `HTMLElement` (its root); the DecoratorNode + selection
// paths touch `document.createElement`; the doc-adapter's debounce
// leans on `setTimeout` (already available under node). happy-dom is
// enough — jsdom is not required.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
