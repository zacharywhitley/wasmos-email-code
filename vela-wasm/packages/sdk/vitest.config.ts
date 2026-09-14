import { defineConfig } from "vitest/config";

// The SDK boots the wasmos-browser runtime-guest interpreter — a
// plain core-Wasm module — plus the counter component. Node's
// default environment handles both (`WebAssembly.instantiate` is
// available; the boot bundle does not touch the DOM). No
// happy-dom / jsdom dependency needed for the boot smoke test.
export default defineConfig({
  test: {
    environment: "node",
    include: ["src/**/*.test.ts"],
    // The counter boot pulls in the ~1.5 MB runtime-guest wasm plus
    // a 145 KB component — well within any reasonable timeout, but
    // the interpreter's startup is not instant.
    testTimeout: 20_000,
  },
});
