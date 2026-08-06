import { defineConfig } from "vitest/config";

// happy-dom because `authenticate` mutates `window.location` on the
// SAML redirect-flow; the provider exercises `window`, `document`,
// and `fetch` (for `logout`).
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
