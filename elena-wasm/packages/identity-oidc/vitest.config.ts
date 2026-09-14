import { defineConfig } from "vitest/config";

// happy-dom because the redirect flow reads/writes `window.location`
// and touches `document.cookie` for the seeded-principal cache.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
