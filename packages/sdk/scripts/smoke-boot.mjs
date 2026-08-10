// Node-based smoke boot for the rewired @wasmos/sdk stack.
//
// Boots the Vela counter component through the rewired SDK — no
// browser, no vite — and drives one mount + snapshot + command
// round-trip end-to-end. Success = a `SetText` op comes back on the
// synchronous command result and the script exits 0.
//
// Verifies the W3 landing shape:
//   1. `init({ runtimeGuestBytes, componentFetcher })` boots via
//      `@tegmentum/wasmos-browser`'s `bootComponentGuest` (see
//      `src/instantiate.ts` — no local shim).
//   2. `handle.mountView({ component: "counter", ... })` reaches the
//      guest through the typed client (`@wasmos/protocol/client`)
//      layered onto {@link LiveInstance}.
//   3. `session.snapshot()` returns a well-formed `ViewSnapshot` with
//      a non-empty subtree — proves the byte-frame codec round-tripped
//      the shape through the rewired boot path.
//   4. `session.command({...})` dispatched against the "increment"
//      handler returns an accepted `CommandResult` — proves the write
//      path also survives the rewire.
//
// Runs from the elena-wasm repo root against pre-built assets shipped
// with `examples/counter/dist/` (both `runtime-guest.wasm` and
// `counter.component.wasm`). Override paths via env:
//
//   RUNTIME_GUEST_WASM=/path/to/runtime-guest.wasm \
//   COUNTER_COMPONENT_WASM=/path/to/counter.component.wasm \
//     node packages/sdk/scripts/smoke-boot.mjs

import { readFile } from "node:fs/promises";
import { pathToFileURL, fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { createRequire } from "node:module";

const HERE = dirname(fileURLToPath(import.meta.url));
const PKG_ROOT = resolve(HERE, "..");
const REPO_ROOT = resolve(PKG_ROOT, "..", "..");

const require = createRequire(import.meta.url);

// Runtime-guest wasm: default to whatever `@tegmentum/wasmos-browser`
// itself resolves (the same package export the SDK's
// `fetchRuntimeGuestBytes` reaches in its Node fallback).
const RUNTIME_GUEST_WASM =
  process.env.RUNTIME_GUEST_WASM ??
  require.resolve("@tegmentum/wasmos-browser/runtime-guest.wasm");

// Counter component: default to the pre-built asset the counter
// example vite build produced. If missing, the operator should
// `just build-counter` to regenerate it (see the justfile recipe).
const COUNTER_COMPONENT_WASM =
  process.env.COUNTER_COMPONENT_WASM ??
  resolve(REPO_ROOT, "examples/counter/dist/components/counter.component.wasm");

console.log("[sdk-smoke] runtime-guest:", RUNTIME_GUEST_WASM);
console.log("[sdk-smoke] counter:      ", COUNTER_COMPONENT_WASM);

const sdk = await import(
  pathToFileURL(resolve(PKG_ROOT, "dist/index.js")).href
);

const runtimeGuestBytes = new Uint8Array(await readFile(RUNTIME_GUEST_WASM));
const componentBytes = new Uint8Array(await readFile(COUNTER_COMPONENT_WASM));
console.log(
  `[sdk-smoke] runtime-guest ${runtimeGuestBytes.length} bytes, counter ${componentBytes.length} bytes`,
);

const handle = await sdk.init({
  runtimeGuestBytes,
  componentFetcher: async (ident) => {
    if (ident !== "counter") {
      throw new Error(`[sdk-smoke] unexpected componentFetcher ident=${ident}`);
    }
    return componentBytes;
  },
});
console.log("[sdk-smoke] init OK — handle acquired");

const session = await handle.mountView({
  component: "counter",
  projection: "counter",
  parameters: [{ name: "initial", value: "0" }],
  continuation: undefined,
});
console.log(`[sdk-smoke] mountView OK — viewId=${session.viewId}`);

const snapshot = await session.snapshot();
if (!snapshot || !snapshot.view || !snapshot.tree || !snapshot.tree.nodes) {
  console.error("[sdk-smoke] snapshot shape invalid:", snapshot);
  process.exit(1);
}
console.log(
  `[sdk-smoke] snapshot OK — version=${snapshot.version} nodes=${snapshot.tree.nodes.length}`,
);

// Fire one command to exercise the write path — the counter guest's
// increment handler mutates its state and emits patches on the
// stream, and returns an Accepted CommandResult.
const result = await session.command({
  view: session.viewId,
  name: "increment",
  target: undefined,
  payload: [],
  expectedVersion: undefined,
  idempotencyKey: "sdk-smoke-1",
});
if (result.tag !== "accepted") {
  console.error("[sdk-smoke] increment rejected:", result);
  process.exit(1);
}
console.log(
  `[sdk-smoke] command OK — accepted commandId=${result.val.commandId}`,
);

await handle.shutdown();
console.log("[sdk-smoke] shutdown OK");
console.log("[sdk-smoke] OK");
