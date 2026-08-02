// End-to-end spike: init(), mountView, metadata, snapshot,
// command(increment), snapshot again. Run:
//
//   node packages/browser/src/spike.mjs
//
// Streams (subscribe-patches) are skipped — see the followup TODO on
// `ViewConnectionImpl.subscribePatches`.

import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

import { init } from "../dist/index.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..", "..");
const RUNTIME_GUEST_PATH = resolve(
  REPO_ROOT,
  "..",
  "git",
  "wit-js-bindgen",
  "examples",
  "wasmos-browser",
  "runtime-guest",
  "wasmcm_runtime_guest.wasm",
);
const COUNTER_PATH = resolve(
  REPO_ROOT,
  "target",
  "wasm32-unknown-unknown",
  "release",
  "counter.component.wasm",
);

const log = (...a) => console.log("[spike]", ...a);

async function main() {
  const runtimeGuestBytes = new Uint8Array(await readFile(RUNTIME_GUEST_PATH));
  log(`runtime-guest bytes: ${runtimeGuestBytes.byteLength}`);

  // Custom componentFetcher — the spike lives outside a public
  // /components/ URL space, so we hand back the counter bytes for any
  // ident.
  const counterBytes = new Uint8Array(await readFile(COUNTER_PATH));
  log(`counter bytes: ${counterBytes.byteLength}`);

  const handle = await init({
    runtimeGuestBytes,
    componentFetcher: async (_ident) => counterBytes,
  });
  log("handle initialised");

  const conn = await handle.mountView({
    component: "counter",
    projection: "counter",
    parameters: [{ name: "initial", value: "42" }],
    continuation: undefined,
  });
  log(`mountView OK — viewId=${conn.viewId}`);

  const meta = await conn.metadata();
  log(`metadata: id=${meta.id} applicationInstance=${meta.applicationInstance} version=${meta.version} placement=${meta.placement}`);

  const snap = await conn.snapshot();
  log(`snapshot: version=${snap.version} rootId=${snap.tree.root} nodeCount=${snap.tree.nodes.length}`);
  const displayText = snap.tree.nodes.find(
    (n) => n.tag === "text" && n.val.id === "counter:display:text",
  );
  if (displayText && displayText.tag === "text") {
    log(`initial counter value: '${displayText.val.value}'`);
  }

  const cmdResult = await conn.command({
    view: conn.viewId,
    name: "increment",
    target: undefined,
    payload: [{ name: "by", value: { tag: "integer", val: 3n } }],
    expectedVersion: undefined,
    idempotencyKey: "spike-increment-1",
  });
  if (cmdResult.tag === "accepted") {
    log(`command(increment by 3) accepted — commandId=${cmdResult.val.commandId}`);
  } else {
    log(`command result: ${JSON.stringify(cmdResult)}`);
  }

  const snap2 = await conn.snapshot();
  const displayText2 = snap2.tree.nodes.find(
    (n) => n.tag === "text" && n.val.id === "counter:display:text",
  );
  if (displayText2 && displayText2.tag === "text") {
    log(`counter value after increment: '${displayText2.val.value}' (version ${snap2.version})`);
  }

  await conn.detach();
  log("detach OK");

  await handle.shutdown();
  log("shutdown OK");
}

main().catch((e) => {
  console.error("[spike] unhandled:", e);
  process.exit(1);
});
