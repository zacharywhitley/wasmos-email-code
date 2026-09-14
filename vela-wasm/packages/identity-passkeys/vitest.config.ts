import { defineConfig } from "vitest/config";

// happy-dom because the provider drives `navigator.credentials` — the
// tests mock the WebAuthn calls at that boundary. See src/*.test.ts
// for the mock harness.
export default defineConfig({
  test: {
    environment: "happy-dom",
    include: ["src/**/*.test.ts"],
  },
});
