// vitest config — Node-side tests for the example's pure-JS wiring
// (panel-alerts + SSR). The tests never touch a browser or the Vite
// dev server; DOM-shaped helpers use happy-dom.
import { defineConfig } from "vitest/config";

export default defineConfig({
    test: {
        include: ["src/**/*.test.mjs"],
        environment: "node",
    },
});
