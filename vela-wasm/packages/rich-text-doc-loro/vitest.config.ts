import { defineConfig } from "vitest/config";

// happy-dom keeps the harness environment-parity with sibling
// @wasmos/rich-text-doc — the loro-crdt-backed store's cross-tab
// path uses BroadcastChannel which happy-dom exposes as a
// structural-copy implementation. The Loro doc surface itself is
// pure JS and runs equally well under node.
export default defineConfig({
    test: {
        environment: "happy-dom",
        include: ["src/**/*.test.ts"],
    },
});
