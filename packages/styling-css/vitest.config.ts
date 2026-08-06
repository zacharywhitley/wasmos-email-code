import { defineConfig } from "vitest/config";

// The CSS backend is pure text emission — no DOM needed for tests.
// A node environment keeps the harness fast and side-effect-free.
export default defineConfig({
  test: {
    environment: "node",
    include: ["src/**/*.test.ts"],
  },
});
