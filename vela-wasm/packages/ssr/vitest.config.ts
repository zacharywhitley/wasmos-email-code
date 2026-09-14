import { defineConfig } from "vitest/config";

// Node-only tests — the supervisor is a Node process abstraction.
// Individual test files spawn a mock render-cli via `node -e "..."`
// so the tests don't require the actual Rust binary to be built.
export default defineConfig({
    test: {
        environment: "node",
        include: ["src/**/*.test.ts"],
    },
});
