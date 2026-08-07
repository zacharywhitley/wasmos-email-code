import { defineConfig } from "vitest/config";

// Node environment is sufficient — the example deliberately does
// not depend on a browser so the D-019 §"Follows-from" Phase-1
// commitment ("the worked example must not depend on a browser")
// stays enforceable in CI without a Playwright rig.
export default defineConfig({
    test: {
        environment: "node",
        include: ["test/**/*.test.mjs"],
    },
});
